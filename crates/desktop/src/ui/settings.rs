//! 实时「通用设置」页（02-layout.md §3 FormSettings、04-cicd-ota.md §5.6、08-multi-instance-federation.md、13-cross-device-sync.md §8.3）：
//! 居中单栏分组表单（`max_w(820px)`），全部网关能力零 CLI 死胡同，均通过原生 GPUI 抽屉完成配置与实时推送更新。

use std::rc::Rc;

use gpui_kit::base::Disableable;
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPeerRequest, KeySummary, NetworkZone, NewKeyRequest, PeerHealth, PeerInfo, SyncConfigDto,
    SyncConflictItem, SyncResolutionChoice, SyncStatus, UpdatePeerRequest, ZoneProfile,
};
use zenpie_x::ota::UpdateState;

use super::components::{
    c, dot, mono, mono_chip, page_header_bar, scroll_column, section_heading, status_pill,
    subtle_pill, surface_card, text,
};
use super::state::{LiveMatrix, format_bytes, format_synced_ago};
use super::*;
use crate::session::{Command, IssuedKeyBanner};
use crate::updater::UpdatePreferences;

/// 可随容器收缩并省略溢出的等宽信息标签（用于长本地路径、Git 仓库 URL 等场景，绝不挤压同行标题）。
fn truncating_mono_chip(p: &Palette, label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(c(p.surface_subtle()))
        .border_1()
        .border_color(c(p.hairline))
        .child(
            mono(p.text_secondary, label, cx)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
}

impl ShellView {
    /// Bridge for dedicated「本地网关与密钥」page (`PageId::Gateway`) until Wave 3B upgrades it.
    #[inline(never)]
    pub(super) fn live_gateway_bridge(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let mut centered = div()
            .w_full()
            .max_w(px(820.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(16.));
        centered = centered.child(page_header_bar(
            p,
            "本地网关与密钥",
            Some("签发推理与管理访问密钥，并配置各网络区域的访问规则".into()),
            None,
        ));
        centered = centered.child(self.settings_access_keys_card(live, cx));
        centered = centered.child(self.settings_zone_profiles_card(live, cx));
        self.padded()
            .child(scroll_column("live-gateway-scroll").child(centered))
            .into_any_element()
    }

    /// Bridge for 2nd-level Settings sub-pages (`Network` / `General` / `Sync` / `Storage`).
    #[inline(never)]
    pub(super) fn live_settings_section(
        &self,
        live: &LiveMatrix,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let (title, subtitle) = match section {
            SettingsSection::Appearance => return self.live_appearance_settings(cx),
            SettingsSection::Network => (
                "网络与代理",
                "管理节点访问权限、局域网/远端安全策略与对等连接",
            ),
            SettingsSection::General => (
                "常规与托盘",
                "设置开机自启、关闭时隐藏到托盘以及本机服务启停",
            ),
            SettingsSection::Sync => ("多设备同步", "跨设备安全同步配置与管理多节点连接"),
            SettingsSection::Storage => (
                "存储与更新",
                "查看 ~/.zenpie 占用空间、清理缓存与检查软件更新",
            ),
        };
        let mut centered = div()
            .w_full()
            .max_w(px(820.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(16.));
        centered = centered.child(page_header_bar(p, title, Some(subtitle.into()), None));
        match section {
            SettingsSection::Appearance => {}
            SettingsSection::Network => {
                centered = centered.child(self.settings_zone_profiles_card(live, cx));
                centered = centered.child(self.settings_federation_card(live, cx));
            }
            SettingsSection::General => {
                centered = centered.child(
                    surface_card(p).p(px(18.)).child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(text(
                                        type_scale::BODY,
                                        p.text_primary,
                                        "关闭窗口时隐藏到系统托盘",
                                    ))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "保持本地服务在后台运行，可随时从托盘图标重新打开主窗口",
                                    )),
                            )
                            .child(
                                Switch::new("settings-close-to-tray")
                                    .checked(self.close_to_tray)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.set_close_to_tray(*checked, cx);
                                    })),
                            ),
                    ),
                );
                centered = centered.child(self.settings_general_card(live, cx));
            }
            SettingsSection::Sync => {
                centered = centered.child(self.settings_sync_card(live, cx));
                centered = centered.child(self.settings_federation_card(live, cx));
            }
            SettingsSection::Storage => {
                centered = centered.child(self.settings_storage_card(live, cx));
                centered = centered.child(self.settings_ota_card(live, cx));
            }
        }
        self.padded()
            .child(
                scroll_column(SharedString::from(format!(
                    "live-settings-{}-scroll",
                    section.as_key()
                )))
                .child(centered),
            )
            .into_any_element()
    }

    /// 实时「通用设置」页。
    ///
    /// 各分组卡片均经 `#[inline(never)] -> AnyElement` 独立建帧，避免 debug 构建下多个大型
    /// `Div` 临时值同帧叠加触发 Windows 主线程栈溢出。
    #[allow(dead_code)]
    #[inline(never)]
    pub(super) fn live_settings(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut centered = div()
            .w_full()
            .max_w(px(820.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(16.));
        centered = centered.child(page_header_bar(
            p,
            "通用设置",
            Some(
                "外观主题、本机网关、存储缓存、跨设备同步、对等联邦、访问密钥与纯 Rust OTA 更新"
                    .into(),
            ),
            None,
        ));
        centered = centered.child(self.settings_general_card(live, cx));
        centered = centered.child(self.settings_storage_card(live, cx));
        centered = centered.child(self.settings_sync_card(live, cx));
        centered = centered.child(self.settings_federation_card(live, cx));
        centered = centered.child(self.settings_access_keys_card(live, cx));
        centered = centered.child(self.settings_zone_profiles_card(live, cx));
        centered = centered.child(self.settings_ota_card(live, cx));

        self.padded()
            .child(scroll_column("live-settings-scroll").child(centered))
            .into_any_element()
    }

    #[inline(never)]
    fn settings_general_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let safe_mode = live.overview.as_ref().is_some_and(|o| o.status.safe_mode);
        let mut card = surface_card(p).p(px(18.)).gap(px(14.));
        card = card.child(section_heading(p, IconName::Settings, "常规与外观", None));
        if safe_mode {
            card = card.child(self.settings_safe_mode_banner());
        }
        card = card.child(self.settings_theme_row(cx));
        card = card.child(self.settings_autostart_row(live.autostart, cx));
        card = card.child(self.settings_daemon_control_row(live, cx));
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_safe_mode_banner(&self) -> AnyElement {
        let p = self.palette();
        div()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .border_1()
            .border_color(c(p.warn).opacity(0.35))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(px(15.))
                    .text_color(c(p.warn)),
            )
            .child(text(
                type_scale::SUB,
                p.warn,
                "当前网关处于安全模式（safe_mode）：仅启用核心管理通道，插件未自动加载。排查配置后请重启本机网关恢复正常服务。",
            ))
            .into_any_element()
    }

    #[inline(never)]
    fn settings_theme_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let theme_idx = match self.mode {
            ThemeMode::Light => 0,
            ThemeMode::Dark => 1,
        };
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "外观皮肤"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "在 Alabaster 浅色与 Graphite 深色主题间即时切换",
                    )),
            )
            .child(div().flex_none().child(self.segmented(
                "settings-theme",
                &["浅色".to_string(), "深色".to_string()],
                theme_idx,
                |this, idx, window, cx| {
                    let next = if idx == 0 {
                        ThemeMode::Light
                    } else {
                        ThemeMode::Dark
                    };
                    this.set_theme(next, window, cx);
                },
                cx,
            )))
            .into_any_element()
    }

    #[inline(never)]
    fn settings_autostart_row(&self, autostart: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "登录时自动启动"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "写入当前用户级自启配置（LaunchAgent / systemd --user / HKCU Run）",
                    )),
            )
            .child(
                div().flex_none().child(
                    Switch::new("settings-autostart")
                        .checked(autostart)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SetAutostart(*checked));
                            }
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_daemon_control_row(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let gateway_addrs = match &live.overview {
            Some(o) => format!("{} · {}", o.status.inference_addr, o.status.admin_addr),
            None if live.status == Status::Error => "未连接（本机 zenpied 未就绪）".to_string(),
            None => "连接中…".to_string(),
        };
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "本机网关运行控制"))
                    .child(mono(p.text_secondary, gateway_addrs, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("settings-daemon-restart")
                            .label("重启网关")
                            .icon(IconName::RotateCw)
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RestartDaemon);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("settings-daemon-shutdown")
                            .label("排空停止")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::ShutdownDaemon);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_storage_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let home_dir = live
            .storage
            .as_ref()
            .map(|s| s.home_dir.clone())
            .unwrap_or_else(|| "~/.zenpie".into());
        let source_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.source_bytes))
            .unwrap_or_else(|| "—".into());
        let cache_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.cache_bytes))
            .unwrap_or_else(|| "—".into());
        let logs_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.logs_bytes))
            .unwrap_or_else(|| "—".into());
        let mut card = surface_card(p).p(px(18.)).gap(px(10.));
        card = card.child(section_heading(
            p,
            IconName::HardDrive,
            "存储与缓存（本地优先）",
            None,
        ));
        card = card.child(
            div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(
                    text(type_scale::SUB, p.text_secondary, "数据目录")
                        .flex_none()
                        .whitespace_nowrap(),
                )
                .child(truncating_mono_chip(p, home_dir, cx)),
        );
        card = card.child(
            div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(
                    text(
                        type_scale::SUB,
                        p.text_secondary,
                        "用户真源（config/ + data/） · 缓存（cache/） · 日志（logs/）",
                    )
                    .flex_1()
                    .min_w_0(),
                )
                .child(mono_chip(
                    p,
                    format!("{source_size} · {cache_size} · {logs_size}"),
                    cx,
                )),
        );
        card = card.child(
            div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(
                    text(
                        type_scale::SUB,
                        p.text_secondary,
                        "仅清空 cache/ 可重建文件，严格保留配置、凭据与已读基线",
                    )
                    .flex_1()
                    .min_w_0(),
                )
                .child(
                    div().flex_none().child(
                        Button::new("settings-clear-cache")
                            .label("清理缓存")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::ClearCache);
                                }
                                cx.notify();
                            })),
                    ),
                ),
        );
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_federation_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let (instance_id_val, local_zone_val) = live
            .overview
            .as_ref()
            .map(|o| {
                let iid = if o.status.instance_id.is_empty() {
                    "—".to_string()
                } else {
                    o.status.instance_id.clone()
                };
                (iid, zone_label(o.status.zone).to_string())
            })
            .unwrap_or_else(|| ("—".into(), "本机".into()));
        let tx_add = live.tx.clone();
        let header_right = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(mono_chip(
                p,
                format!("{instance_id_val} · {local_zone_val}"),
                cx,
            ))
            .child(
                Button::new("settings-peer-add")
                    .label("添加节点")
                    .icon(IconName::Plus)
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_peer_sheet(window, cx, tx_add.clone(), None);
                    })),
            )
            .into_any_element();

        let mut card = surface_card(p)
            .p(px(18.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Globe,
                "节点与对等联邦",
                Some(header_right),
            ));

        if live.peers.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "当前为单机模式，未关联对等节点。点击右上角「添加节点」即可接入内网或远端 ZenPie 实例，单跳非传递汇聚其模型与 MCP 工具。",
            ));
        } else {
            for peer in &live.peers {
                card = card.child(self.settings_peer_row(peer, live.tx.clone(), cx));
            }
        }
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_peer_row(
        &self,
        peer: &PeerInfo,
        tx_edit: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let peer_edit = peer.clone();
        let pid_probe = peer.id.clone();
        let pid_rm = peer.id.clone();
        let st = if !peer.enabled {
            Status::Idle
        } else {
            match peer.health {
                PeerHealth::Online => Status::Ok,
                PeerHealth::Degraded => Status::Warn,
                PeerHealth::Unreachable | _ => Status::Error,
            }
        };
        let mut meta_line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(mono(p.text_secondary, peer.inference_url.clone(), cx));
        if let Some(env_tag) = &peer.env
            && !env_tag.trim().is_empty()
        {
            meta_line = meta_line.child(subtle_pill(p, env_tag.clone()));
        }
        if !peer.enabled {
            meta_line = meta_line.child(subtle_pill(p, "已停用"));
        } else if peer.model_count > 0 || peer.mcp_tool_count > 0 {
            meta_line = meta_line.child(subtle_pill(
                p,
                format!("{} 模型 · {} MCP", peer.model_count, peer.mcp_tool_count),
            ));
        }
        if let Some(ms) = peer.latency_ms {
            meta_line = meta_line.child(subtle_pill(p, format!("{ms}ms")));
        }

        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, st))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                format!("{}（{}）", peer.name, zone_label(peer.zone)),
                            ))
                            .child(mono_chip(p, peer.id.clone(), cx)),
                    )
                    .child(meta_line),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("set-edit-peer-{}", peer.id)))
                            .label("编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_peer_sheet(
                                    window,
                                    cx,
                                    tx_edit.clone(),
                                    Some(peer_edit.clone()),
                                );
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("set-probe-{}", peer.id)))
                            .label("探测")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::ProbePeer {
                                        id: pid_probe.clone(),
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("set-rm-peer-{}", peer.id)))
                            .label("移除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ =
                                        live.tx.send(Command::RemovePeer { id: pid_rm.clone() });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// P1：客户端 API Key 与网关管理 Key 管理卡片。
    #[inline(never)]
    fn settings_access_keys_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tx_api = live.tx.clone();
        let tx_admin = live.tx.clone();
        let zone_profiles = live.zone_profiles.clone();
        let agents = live.agents.clone();

        let header_right = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                Button::new("settings-add-api-key")
                    .label("创建 API Key")
                    .icon(IconName::Plus)
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_api_key_sheet(
                            window,
                            cx,
                            tx_api.clone(),
                            zone_profiles.clone(),
                            agents.clone(),
                        );
                    })),
            )
            .child(
                Button::new("settings-add-admin-key")
                    .label("创建管理 Key")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_admin_key_sheet(window, cx, tx_admin.clone());
                    })),
            )
            .into_any_element();

        let mut card = surface_card(p)
            .p(px(18.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Settings2,
                "客户端 API Key 与管理 Key",
                Some(header_right),
            ));

        if let Some(issued) = &live.issued_key {
            card = card.child(self.settings_issued_key_banner(issued, cx));
        }

        // 推理面 API Key 列表
        card = card.child(
            div()
                .pt(px(8.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .items_center()
                .justify_between()
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("推理面客户端 API Key（{}）", live.api_keys.len()),
                )),
        );
        if live.api_keys.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未签发客户端 API Key。给外部客户端或本机 Agent 分配独立 Key，并可按安全域策略收窄可见能力。",
            ));
        } else {
            for key in &live.api_keys {
                card = card.child(self.settings_api_key_row(key, cx));
            }
        }

        // 管理面 Admin Key 列表
        let admin_count = live.admin_keys.len();
        card = card.child(
            div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .items_center()
                .justify_between()
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("网关管理面 Admin Key（{admin_count}）"),
                )),
        );
        for key in &live.admin_keys {
            card = card.child(self.settings_admin_key_row(key, admin_count <= 1, cx));
        }

        card.into_any_element()
    }

    #[inline(never)]
    fn settings_issued_key_banner(
        &self,
        issued: &IssuedKeyBanner,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let secret_copy = issued.secret.clone();
        div()
            .p(px(12.))
            .rounded(px(8.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .border_1()
            .border_color(c(p.warn).opacity(0.35))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        format!(
                            "一次性 {} 明文（{} · {}，关闭后不可再次查看）：",
                            issued.kind, issued.label, issued.id
                        ),
                    ))
                    .child(mono(p.text_primary, issued.secret.clone(), cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("settings-copy-issued-key")
                            .label("复制")
                            .icon(IconName::Copy)
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    secret_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制新密钥明文到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("settings-dismiss-issued-key")
                            .label("我已保存")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.issued_key = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_api_key_row(&self, key: &KeySummary, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let kid = key.id.clone();
        let mut tags = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(text(
                type_scale::BODY,
                p.text_primary,
                if key.label.trim().is_empty() {
                    key.id.clone()
                } else {
                    key.label.clone()
                },
            ))
            .child(mono_chip(p, key.id.clone(), cx));
        if let Some(agent) = &key.agent
            && !agent.trim().is_empty()
        {
            tags = tags.child(subtle_pill(p, format!("Agent: {agent}")));
        }
        if let Some(zp) = &key.profile
            && !zp.trim().is_empty()
        {
            tags = tags.child(subtle_pill(p, format!("安全域策略: {zp}")));
        }
        if !key.allowed_zones.is_empty() {
            let zs: Vec<&str> = key.allowed_zones.iter().map(|z| z.label()).collect();
            tags = tags.child(subtle_pill(p, format!("允许域: {}", zs.join("/"))));
        }
        if !key.allowed_envs.is_empty() {
            tags = tags.child(subtle_pill(
                p,
                format!("允许环境: {}", key.allowed_envs.join(", ")),
            ));
        }
        div()
            .pt(px(8.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(div().flex_1().min_w_0().child(tags))
            .child(
                Button::new(SharedString::from(format!("rm-api-key-{}", key.id)))
                    .label("吊销")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RemoveApiKey { id: kid.clone() });
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_admin_key_row(
        &self,
        key: &KeySummary,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let kid = key.id.clone();
        div()
            .pt(px(8.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        if key.label.trim().is_empty() {
                            key.id.clone()
                        } else {
                            key.label.clone()
                        },
                    ))
                    .child(mono_chip(p, key.id.clone(), cx)),
            )
            .child(
                Button::new(SharedString::from(format!("rm-admin-key-{}", key.id)))
                    .label(if is_last {
                        "最后一把不可吊销"
                    } else {
                        "吊销"
                    })
                    .danger()
                    .ghost()
                    .compact()
                    .disabled(is_last)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_last {
                            return;
                        }
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RemoveAdminKey { id: kid.clone() });
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// P2：安全域策略（Zone Profiles）管理卡片。
    #[inline(never)]
    fn settings_zone_profiles_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tx_add = live.tx.clone();
        let header_right = Button::new("settings-zp-add")
            .label("新增策略")
            .icon(IconName::Plus)
            .outline()
            .compact()
            .on_click(cx.listener(move |_, _, window, cx| {
                open_zone_profile_sheet(window, cx, tx_add.clone(), None);
            }))
            .into_any_element();

        let mut card = surface_card(p)
            .p(px(18.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Network,
                "安全域策略（Zone Profiles）",
                Some(header_right),
            ));

        if live.zone_profiles.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未创建安全域策略。创建后可在签发客户端 API Key 时绑定，防止内网敏感项目误路由到公网节点。",
            ));
        } else {
            for zp in &live.zone_profiles {
                card = card.child(self.settings_zone_profile_row(zp, live.tx.clone(), cx));
            }
        }

        card.into_any_element()
    }

    #[inline(never)]
    fn settings_zone_profile_row(
        &self,
        zp: &ZoneProfile,
        tx_edit: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let zp_edit = zp.clone();
        let zp_id_rm = zp.id.clone();
        let zones_desc = if zp.allowed_zones.is_empty() {
            "全部安全域".to_string()
        } else {
            zp.allowed_zones
                .iter()
                .map(|z| z.label())
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let envs_desc = if zp.allowed_envs.is_empty() {
            "全部环境".to_string()
        } else {
            zp.allowed_envs.join(", ")
        };
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        if zp.label.trim().is_empty() {
                            zp.id.clone()
                        } else {
                            zp.label.clone()
                        },
                    ))
                    .child(mono_chip(p, zp.id.clone(), cx))
                    .child(subtle_pill(p, format!("安全域: {zones_desc}")))
                    .child(subtle_pill(p, format!("环境: {envs_desc}"))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("settings-zp-edit-{}", zp.id)))
                            .label("编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_zone_profile_sheet(
                                    window,
                                    cx,
                                    tx_edit.clone(),
                                    Some(zp_edit.clone()),
                                );
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("settings-zp-rm-{}", zp.id)))
                            .label("删除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RemoveZoneProfile {
                                        id: zp_id_rm.clone(),
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_ota_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let prefs = live
            .ota
            .as_ref()
            .map(|o| o.prefs.clone())
            .unwrap_or_default();
        let auto_disabled = live.ota.as_ref().is_some_and(|o| o.auto_disabled);
        let ota_state = live
            .ota
            .as_ref()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);

        let state_text = match &ota_state {
            UpdateState::Idle => format!("当前版本 v{}（空闲）", env!("CARGO_PKG_VERSION")),
            UpdateState::Checking => "正在检查官方稳定版本…".to_string(),
            UpdateState::UpToDate => format!("当前已是最新版本 v{}", env!("CARGO_PKG_VERSION")),
            UpdateState::Available(offer) => {
                format!(
                    "发现新版本 v{}（资产：{}）",
                    offer.version, offer.asset_name
                )
            }
            UpdateState::Downloading { version } => format!("正在下载并四重校验 v{version}…"),
            UpdateState::Ready(prep) => {
                format!("v{} 已校验就绪，点击「立即重启更新」原子切换", prep.version)
            }
            UpdateState::Failed(err) => format!("检查或下载失败：{err}"),
        };

        let prefs_auto_check = prefs.clone();
        let prefs_auto_dl = prefs.clone();

        let mut actions = div().flex().items_center().gap(px(8.)).child(
            Button::new("ota-check-now")
                .label("检查更新")
                .icon(IconName::RefreshCw)
                .outline()
                .compact()
                .disabled(matches!(
                    ota_state,
                    UpdateState::Checking | UpdateState::Downloading { .. }
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(live) = &mut this.live {
                        let _ = live.tx.send(Command::OtaCheck);
                        live.message = Some("正在检查客户端更新…".into());
                    }
                    cx.notify();
                })),
        );

        match &ota_state {
            UpdateState::Available(offer) => {
                let offer_dl = offer.clone();
                actions = actions.child(
                    Button::new("ota-download-now")
                        .label(format!("下载更新 v{}", offer.version))
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaDownload(offer_dl.clone()));
                                live.message = Some("正在下载并校验更新包…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            UpdateState::Ready(_) => {
                actions = actions.child(
                    Button::new("ota-restart-apply")
                        .label("立即重启更新")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaRestartAndApply);
                                live.message = Some("正在排空网关并应用更新…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            _ => {}
        }

        let mut card = surface_card(p).p(px(18.)).gap(px(12.));
        card = card.child(section_heading(
            p,
            IconName::RefreshCw,
            "软件更新（纯 Rust OTA）",
            Some(mono_chip(p, format!("v{}", env!("CARGO_PKG_VERSION")), cx).into_any_element()),
        ));
        card = card.child(text(type_scale::SUB, p.text_secondary, state_text));
        if auto_disabled {
            card = card.child(text(
                type_scale::SUB,
                p.warn,
                "当前处于开发调试构建或设置了 ZENPIE_NO_UPDATE=1，自动检查已豁免。",
            ));
        }
        card = card.child(
            div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(text(
                    type_scale::BODY,
                    p.text_primary,
                    "启动与每日自动检查更新",
                ))
                .child(
                    Switch::new("ota-auto-check")
                        .checked(prefs.auto_check)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                let next = UpdatePreferences {
                                    auto_check: *checked,
                                    auto_download: prefs_auto_check.auto_download,
                                };
                                let _ = live.tx.send(Command::SetUpdatePrefs(next));
                            }
                            cx.notify();
                        })),
                ),
        );
        card = card.child(
            div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(text(
                    type_scale::BODY,
                    p.text_primary,
                    "发现新版时自动后台下载（仍需手动点击重启）",
                ))
                .child(
                    Switch::new("ota-auto-download")
                        .checked(prefs.auto_download)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                let next = UpdatePreferences {
                                    auto_check: prefs_auto_dl.auto_check,
                                    auto_download: *checked,
                                };
                                let _ = live.tx.send(Command::SetUpdatePrefs(next));
                            }
                            cx.notify();
                        })),
                ),
        );
        card = card.child(div().pt(px(4.)).child(actions));
        card.into_any_element()
    }

    /// 「设置 → 跨设备同步（私有 Git 仓库）」卡片（13-cross-device-sync.md §8.3）。
    #[inline(never)]
    fn settings_sync_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let sync = live.sync.clone().unwrap_or_default();
        let header_right = self.settings_sync_header_right(&sync, live.tx.clone(), cx);

        let mut card = surface_card(p).p(px(18.)).gap(px(12.));
        card = card.child(section_heading(
            p,
            IconName::Github,
            "跨设备同步（私有 Git 仓库）",
            Some(header_right),
        ));
        card = card.child(self.settings_sync_summary_rows(&sync, cx));
        if !sync.remote_ahead.is_empty() || !sync.local_ahead.is_empty() {
            card = card.child(self.settings_sync_delta_box(&sync, cx));
        }
        card = card.child(self.settings_sync_toggle_enable_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_agents_md_row(live, &sync, cx));
        card = card.child(self.settings_sync_toggle_prefs_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_peers_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_secrets_row(&sync, live.tx.clone(), cx));
        if let Some(phrase) = &live.generated_sync_key {
            card = card.child(self.settings_sync_key_banner(phrase, cx));
        }
        if !sync.pending_install_plugins.is_empty() {
            card = card
                .child(self.settings_sync_pending_plugins_row(&sync.pending_install_plugins, cx));
        }
        if !sync.pending_sync_agents.is_empty() {
            card = card.child(self.settings_sync_pending_agents_row(&sync.pending_sync_agents, cx));
        }
        if !sync.conflicts.is_empty() {
            card = card.child(self.settings_sync_conflicts_box(&sync.conflicts, cx));
        }
        card = card.child(self.settings_sync_actions_row(live.tx.clone(), cx));
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_header_right(
        &self,
        sync: &SyncStatus,
        tx_for_sheet: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let git_desc = if sync.git_available {
            sync.git_version
                .clone()
                .unwrap_or_else(|| "已检测到系统 git".into())
        } else {
            "未检测到 git 命令".into()
        };
        let cfg_for_sheet = sync.config.clone();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(status_pill(
                p,
                if sync.git_available {
                    Status::Ok
                } else {
                    Status::Warn
                },
                git_desc,
            ))
            .child(
                Button::new("sync-open-config")
                    .label(if sync.config.remote_url.is_empty() {
                        "绑定私有仓库"
                    } else {
                        "配置仓库"
                    })
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_sync_config_sheet(
                            window,
                            cx,
                            tx_for_sheet.clone(),
                            cfg_for_sheet.clone(),
                            false,
                        );
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_summary_rows(&self, sync: &SyncStatus, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let remote_desc = if sync.config.remote_url.is_empty() {
            "尚未绑定私有仓库".into()
        } else {
            format!("{} ({})", sync.config.remote_url, sync.config.branch)
        };
        let device_desc = if sync.config.device_name.trim().is_empty() {
            "自动使用宿主机名".into()
        } else {
            sync.config.device_name.clone()
        };
        let proxy_desc = match sync.config.proxy.trim() {
            "" | "inherit" => "继承系统代理（inherit）".to_string(),
            "direct" => "强制直连（direct）".to_string(),
            other => other.to_string(),
        };
        let auto_fetch_desc = if sync.config.auto_fetch_interval_mins == 0 {
            "手动触发".to_string()
        } else {
            format!("每 {} 分钟静默检查", sync.config.auto_fetch_interval_mins)
        };

        let mut box_el = div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(12.));
        box_el = box_el.child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(
                    text(type_scale::SUB, p.text_secondary, "私有仓库与分支")
                        .flex_none()
                        .whitespace_nowrap(),
                )
                .child(truncating_mono_chip(p, remote_desc, cx)),
        );
        box_el = box_el.child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "设备标识 · 代理 · 检查周期",
                ))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("{device_desc} · {proxy_desc} · {auto_fetch_desc}"),
                )),
        );
        box_el = box_el.child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(text(type_scale::SUB, p.text_secondary, "同步状态"))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!(
                        "{} · 待拉取 {} · 待推送 {} · 冲突 {}",
                        format_synced_ago(sync.last_synced_at),
                        sync.remote_ahead.len(),
                        sync.local_ahead.len(),
                        sync.conflicts.len()
                    ),
                )),
        );
        box_el.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_delta_box(&self, sync: &SyncStatus, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut delta_box = div()
            .p(px(10.))
            .rounded(px(8.))
            .bg(c(p.surface_subtle()))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(6.));
        if !sync.remote_ahead.is_empty() {
            let mut chips = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .items_center()
                .child(subtle_pill(
                    p,
                    format!("远端待拉取（{}）", sync.remote_ahead.len()),
                ));
            for path in sync.remote_ahead.iter().take(12) {
                chips = chips.child(mono_chip(p, path.clone(), cx));
            }
            if sync.remote_ahead.len() > 12 {
                chips = chips.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("… 等 {} 项", sync.remote_ahead.len()),
                ));
            }
            delta_box = delta_box.child(chips);
        }
        if !sync.local_ahead.is_empty() {
            let mut chips = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .items_center()
                .child(subtle_pill(
                    p,
                    format!("本地待推送（{}）", sync.local_ahead.len()),
                ));
            for path in sync.local_ahead.iter().take(12) {
                chips = chips.child(mono_chip(p, path.clone(), cx));
            }
            if sync.local_ahead.len() > 12 {
                chips = chips.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("… 等 {} 项", sync.local_ahead.len()),
                ));
            }
            delta_box = delta_box.child(chips);
        }
        delta_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_enable_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_toggle = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(text(
                type_scale::BODY,
                p.text_primary,
                "启用跨设备同步（默认关闭，手动优先）",
            ))
            .child(
                Switch::new("settings-sync-enabled")
                    .checked(sync.enabled)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_toggle.clone();
                            next.enabled = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_agents_md_row(
        &self,
        live: &LiveMatrix,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_agents_md = sync.config.clone();
        let rules_status_label =
            if live.global_rules.exists && !live.global_rules.content.trim().is_empty() {
                format!("已配置 · {}", format_bytes(live.global_rules.bytes as u64))
            } else if live.global_rules.exists {
                "空文件".to_string()
            } else {
                "尚未创建".to_string()
            };
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "同步 AGENTS.md 全局指令规则（local/agents-md/*）",
                            ))
                            .child(subtle_pill(p, rules_status_label)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "跨设备同步 ~/.zenpie/config/AGENTS.md 及片段；拉取后受影响 Agent 标为待确认，绝不盲写本机配置",
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sync-goto-agents-md")
                            .label("去编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goto(PageId::Agents);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-sync-agents-md")
                            .checked(sync.config.sync_agents_md)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_agents_md.clone();
                                    next.sync_agents_md = *checked;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_prefs_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_prefs = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "同步跨设备桌面偏好（local/desktop-prefs.json）",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "仅同步主题模式等跨设备项，自动剔除本机窗口像素坐标",
                    )),
            )
            .child(
                Switch::new("settings-sync-desktop-prefs")
                    .checked(sync.config.sync_desktop_prefs)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_prefs.clone();
                            next.sync_desktop_prefs = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_peers_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_peers = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "同步对等联邦节点模板（不含管理与推理密钥）",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "仅同步节点地址、安全域与环境标签，各机独立持有凭据",
                    )),
            )
            .child(
                Switch::new("settings-sync-peers-template")
                    .checked(sync.config.sync_peers_template)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_peers.clone();
                            next.sync_peers_template = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_secrets_row(
        &self,
        sync: &SyncStatus,
        tx_for_key_sheet: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let fp_desc = if sync.config.sync_secrets {
            match &sync.config.sync_key_fingerprint {
                Some(fp) => format!("已开启 E2EE（指纹 {fp}）"),
                None => "已开启 E2EE，但缺少 SyncKey（需生成或录入）".into(),
            }
        } else {
            "已关闭（默认零密文上传）".into()
        };
        let cfg_for_key_sheet = sync.config.clone();
        let cfg_for_gen_key = sync.config.clone();
        let cfg_for_secrets = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "端到端加密同步凭据（enc:sync:v1:）",
                    ))
                    .child(text(type_scale::SUB, p.text_secondary, fp_desc)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sync-import-key")
                            .label("录入 SyncKey")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_sync_config_sheet(
                                    window,
                                    cx,
                                    tx_for_key_sheet.clone(),
                                    cfg_for_key_sheet.clone(),
                                    true,
                                );
                            })),
                    )
                    .child(
                        Button::new("sync-gen-key")
                            .label("生成 SyncKey")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_gen_key.clone();
                                    next.sync_secrets = true;
                                    next.generate_sync_key = true;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-sync-secrets")
                            .checked(sync.config.sync_secrets)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_secrets.clone();
                                    next.sync_secrets = *checked;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_key_banner(&self, phrase: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let phrase_copy = phrase.to_string();
        div()
            .p(px(12.))
            .rounded(px(8.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .border_1()
            .border_color(c(p.warn).opacity(0.35))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "一次性 SyncKey 恢复口令（请妥善抄存，其他设备录入后方可解密凭据）：",
                    ))
                    .child(mono(p.text_primary, phrase.to_string(), cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("sync-copy-key")
                            .label("复制")
                            .icon(IconName::Copy)
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    phrase_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制 SyncKey 恢复口令到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sync-hide-key")
                            .label("我已保存")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.generated_sync_key = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_pending_plugins_row(
        &self,
        plugins: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap(px(10.))
            .child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "同步发现 {} 个待确认插件（{}），请在「插件中心」审阅权限与 SHA-256 后安装启用。",
                    plugins.len(),
                    plugins.join("、")
                ),
            ))
            .child(
                Button::new("sync-goto-plugins")
                    .label("前往插件中心")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Plugins);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_pending_agents_row(
        &self,
        agents: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap(px(10.))
            .child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "规则或 Profile 已更新，受影响 Agent（{}）已标为 PendingSync，请在「Agent 接入」确认 SyncPlan Diff 后落盘。",
                    agents.join("、")
                ),
            ))
            .child(
                Button::new("sync-goto-agents")
                    .label("前往 Agent 接入")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Agents);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// 三方并发冲突逐项裁决面板（含本机与远端脱敏摘要对比）。
    #[inline(never)]
    fn settings_sync_conflicts_box(
        &self,
        conflicts: &[SyncConflictItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let mut conflicts_box = div()
            .p(px(12.))
            .rounded(px(8.))
            .bg(c(p.error).opacity(if p.is_dark() { 0.12 } else { 0.06 }))
            .border_1()
            .border_color(c(p.error).opacity(0.32))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(text(
                type_scale::BODY,
                p.error,
                format!(
                    "发现 {} 项并发冲突（已暂停写入，请逐文件裁决）：",
                    conflicts.len()
                ),
            ));
        for citem in conflicts {
            conflicts_box = conflicts_box.child(self.settings_sync_conflict_item(citem, cx));
        }
        conflicts_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_conflict_item(
        &self,
        citem: &SyncConflictItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let p_keep = citem.path.clone();
        let p_accept = citem.path.clone();
        let local_snip = truncate_preview(&citem.local_preview, 6, 320);
        let remote_snip = truncate_preview(&citem.remote_preview, 6, 320);
        let mut item_box = div()
            .pt(px(8.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(6.));
        item_box = item_box.child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(mono(p.text_primary, citem.path.clone(), cx))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!(
                                "Local: {} | Remote: {}",
                                citem
                                    .local_hash
                                    .as_deref()
                                    .map_or("—", |h| &h[..h.len().min(8)]),
                                citem
                                    .remote_hash
                                    .as_deref()
                                    .map_or("—", |h| &h[..h.len().min(8)]),
                            ),
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new(SharedString::from(format!("sync-keep-{}", citem.path)))
                                .label("保留本地")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::SyncResolve {
                                            path: p_keep.clone(),
                                            choice: SyncResolutionChoice::KeepLocal,
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sync-accept-{}", citem.path)))
                                .label("采纳远端")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::SyncResolve {
                                            path: p_accept.clone(),
                                            choice: SyncResolutionChoice::AcceptRemote,
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        );
        if !local_snip.is_empty() || !remote_snip.is_empty() {
            item_box = item_box.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .rounded(px(6.))
                            .bg(c(p.surface_subtle()))
                            .border_1()
                            .border_color(c(p.hairline))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(text(type_scale::SUB, p.text_secondary, "本机摘要"))
                            .child(mono(
                                p.text_primary,
                                if local_snip.is_empty() {
                                    "（本机已删除或为空）".to_string()
                                } else {
                                    local_snip
                                },
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .rounded(px(6.))
                            .bg(c(p.surface_subtle()))
                            .border_1()
                            .border_color(c(p.hairline))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(text(type_scale::SUB, p.text_secondary, "远端摘要"))
                            .child(mono(
                                p.text_primary,
                                if remote_snip.is_empty() {
                                    "（远端已删除或为空）".to_string()
                                } else {
                                    remote_snip
                                },
                                cx,
                            )),
                    ),
            );
        }
        item_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_actions_row(
        &self,
        tx_for_snapshot: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .pt(px(4.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                Button::new("sync-fetch")
                    .label("检查远端更新")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncFetch);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-pull-preview")
                    .label("预览拉取")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPull { apply: false });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-pull-apply")
                    .label("拉取并应用")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPull { apply: true });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-push")
                    .label("推送本地变更")
                    .primary()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPush { message: None });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-offline-snapshot")
                    .label("离线快照导出 / 导入")
                    .icon(IconName::FileText)
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_sync_snapshot_sheet(window, cx, tx_for_snapshot.clone());
                    })),
            )
            .into_any_element()
    }
}

fn truncate_preview(raw: &str, max_lines: usize, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = trimmed.lines().take(max_lines).collect();
    let more_lines = trimmed.lines().count() > max_lines;
    let mut joined = lines.join("\n");
    let more_chars = joined.chars().count() > max_chars;
    if more_chars {
        joined = joined.chars().take(max_chars).collect();
    }
    if more_lines || more_chars {
        joined.push_str("\n…");
    }
    joined
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split([',', '，', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

// ------------------------------------------------------------------ 1. 跨设备 Git 同步配置抽屉

struct SyncConfigSheet {
    tx: UnboundedSender<Command>,
    base: SyncConfigDto,
    remote_url: Entity<InputState>,
    branch: Entity<InputState>,
    device_name: Entity<InputState>,
    proxy_mode: usize,
    proxy_custom: Entity<InputState>,
    auto_fetch: Entity<InputState>,
    sync_key_phrase: Entity<InputState>,
    error: Option<String>,
}

fn open_sync_config_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    base: SyncConfigDto,
    focus_key: bool,
) {
    let (proxy_mode, custom_val) = match base.proxy.trim() {
        "" | "inherit" => (0, String::new()),
        "direct" => (1, String::new()),
        other => (2, other.to_string()),
    };
    let remote_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.remote_url.clone())
            .placeholder("git@github.com:yourname/zenpie-sync.git 或 https://...")
    });
    let branch = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(if base.branch.trim().is_empty() {
                "main".to_string()
            } else {
                base.branch.clone()
            })
            .placeholder("main")
    });
    let device_name = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.device_name.clone())
            .placeholder("留空自动使用宿主机名（如 macbook-pro）")
    });
    let proxy_custom = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(custom_val)
            .placeholder("http://127.0.0.1:7897 或 socks5://127.0.0.1:7890")
    });
    let auto_fetch = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.auto_fetch_interval_mins.to_string())
            .placeholder("0 表示纯手动，如 30")
    });
    let sync_key_phrase = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("可选：在新设备上录入其他设备生成的 SyncKey 恢复口令")
    });
    let focus_target = if focus_key {
        sync_key_phrase.clone()
    } else {
        remote_url.clone()
    };
    let view = cx.new(|_| SyncConfigSheet {
        tx,
        base,
        remote_url,
        branch,
        device_name,
        proxy_mode,
        proxy_custom,
        auto_fetch,
        sync_key_phrase,
        error: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title("配置跨设备 Git 同步仓库")
            .child(view.clone())
    });
}

impl SyncConfigSheet {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remote_url = self.remote_url.read(cx).value().trim().to_string();
        let branch_raw = self.branch.read(cx).value().trim().to_string();
        let branch = if branch_raw.is_empty() {
            "main".to_string()
        } else {
            branch_raw
        };
        let device_name = self.device_name.read(cx).value().trim().to_string();
        let proxy = match self.proxy_mode {
            0 => "inherit".to_string(),
            1 => "direct".to_string(),
            _ => {
                let custom = self.proxy_custom.read(cx).value().trim().to_string();
                if custom.is_empty() {
                    self.error = Some("选择自定义代理时请填写代理地址，或切回「继承全局」".into());
                    cx.notify();
                    return;
                }
                custom
            }
        };
        let auto_fetch_raw = self.auto_fetch.read(cx).value().trim().to_string();
        let auto_fetch_interval_mins = if auto_fetch_raw.is_empty() {
            0
        } else {
            match auto_fetch_raw.parse::<u32>() {
                Ok(v) => v,
                Err(_) => {
                    self.error = Some("自动检查周期必须为非负整数（分钟）".into());
                    cx.notify();
                    return;
                }
            }
        };
        let phrase_raw = self.sync_key_phrase.read(cx).value().trim().to_string();
        let sync_key_phrase = if phrase_raw.is_empty() {
            None
        } else {
            Some(phrase_raw)
        };
        let mut next = self.base.clone();
        let was_empty = next.remote_url.trim().is_empty();
        next.remote_url = remote_url.clone();
        next.branch = branch;
        next.device_name = device_name;
        next.proxy = proxy;
        next.auto_fetch_interval_mins = auto_fetch_interval_mins;
        next.generate_sync_key = false;
        if sync_key_phrase.is_some() {
            next.sync_secrets = true;
        }
        next.sync_key_phrase = sync_key_phrase;
        if remote_url.is_empty() {
            next.enabled = false;
        } else if was_empty {
            next.enabled = true;
        }
        let _ = self.tx.send(Command::SyncUpdateConfig(next));
        window.close_sheet(cx);
    }

    fn unlink(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.base.clone();
        next.enabled = false;
        next.remote_url.clear();
        next.sync_key_phrase = None;
        next.generate_sync_key = false;
        let _ = self.tx.send(Command::SyncUpdateConfig(next));
        window.close_sheet(cx);
    }
}

impl Render for SyncConfigSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let has_remote = !self.base.remote_url.trim().is_empty();
        let proxy_labels = ["继承全局", "强制直连", "自定义代理"];

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(
                "仅调用宿主机系统 git 与你自有的私有仓库同步；严禁上传明文密钥或本机端口状态。",
            ))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("私有 Git 仓库地址"))
                    .child(Input::new(&self.remote_url)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("分支"))
                            .child(Input::new(&self.branch)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("本机设备名称"))
                            .child(Input::new(&self.device_name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("Git 网络代理"))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .children(proxy_labels.iter().enumerate().map(|(idx, label)| {
                                let active = self.proxy_mode == idx;
                                Button::new(SharedString::from(format!("sync-proxy-mode-{idx}")))
                                    .label(*label)
                                    .compact()
                                    .when(active, |b| b.primary())
                                    .when(!active, |b| b.outline())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.proxy_mode = idx;
                                        this.error = None;
                                        cx.notify();
                                    }))
                            })),
                    )
                    .when(self.proxy_mode == 2, |d| {
                        d.child(Input::new(&self.proxy_custom))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("静默检查远端更新周期（分钟，0 为纯手动）"),
                    )
                    .child(Input::new(&self.auto_fetch)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("录入 SyncKey 恢复口令（可选，开启端到端凭据同步时使用）"),
                    )
                    .child(Input::new(&self.sync_key_phrase))
                    .child(div().text_xs().text_color(muted).child(
                        if let Some(fp) = &self.base.sync_key_fingerprint {
                            format!("当前已绑定 SyncKey（指纹 {fp}），留空则保持不变。")
                        } else {
                            "口令仅存入本机安全存储，永不上传至 Git 仓库。".into()
                        },
                    )),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().when(has_remote, |d| {
                        d.child(
                            Button::new("sync-sheet-unlink")
                                .label("解绑仓库")
                                .danger()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.unlink(window, cx);
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("sync-sheet-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| {
                                        window.close_sheet(cx);
                                    }),
                            )
                            .child(
                                Button::new("sync-sheet-save")
                                    .label("保存配置")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 2. 离线快照导出 / 导入抽屉

struct SyncSnapshotSheet {
    tx: UnboundedSender<Command>,
    include_secrets: bool,
    payload: Entity<TextareaState>,
    busy: bool,
    status_msg: Option<String>,
    error: Option<String>,
    _task: Option<Task<()>>,
}

fn open_sync_snapshot_sheet(window: &mut Window, cx: &mut App, tx: UnboundedSender<Command>) {
    let payload = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(16)
            .placeholder("点击「导出快照」生成当前网关规范 JSON，或粘贴来自其他设备的快照 JSON 后点击「导入到网关」…")
    });
    let view = cx.new(|_| SyncSnapshotSheet {
        tx,
        include_secrets: false,
        payload,
        busy: false,
        status_msg: None,
        error: None,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _, _| {
        sheet
            .size(px(620.))
            .overlay_closable(false)
            .title("离线配置快照导出 / 导入")
            .child(view.clone())
    });
}

impl SyncSnapshotSheet {
    fn export_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        self.status_msg = None;
        let tx = self.tx.clone();
        let include_secrets = self.include_secrets;
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            let sent = tx
                .send(Command::SyncExportSnapshot {
                    include_secrets,
                    reply,
                })
                .is_ok();
            let res = if sent {
                rx.await
                    .unwrap_or_else(|_| Err("本机网关会话已关闭".into()))
            } else {
                Err("本机网关会话已关闭".into())
            };
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match res {
                    Ok(json) => {
                        view.payload.update(cx, |state, cx| {
                            state.set_value(json, window, cx);
                        });
                        view.status_msg =
                            Some("已导出当前网关规范快照，可复制到另一台设备导入".into());
                    }
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn import_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        let json = self.payload.read(cx).value().trim().to_string();
        if json.is_empty() {
            self.error = Some("请先粘贴快照 JSON 再执行导入".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        self.status_msg = None;
        let tx = self.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            let sent = tx.send(Command::SyncImportSnapshot { json, reply }).is_ok();
            let res = if sent {
                rx.await
                    .unwrap_or_else(|_| Err("本机网关会话已关闭".into()))
            } else {
                Err("本机网关会话已关闭".into())
            };
            let _ = this.update_in(cx, |view, _, cx| {
                view.busy = false;
                match res {
                    Ok(msg) => view.status_msg = Some(msg),
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for SyncSnapshotSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let has_payload = !self.payload.read(cx).value().trim().is_empty();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("适用于无 Git 仓库的内网隔离迁移：通过 zenpied 单写者接口导出/导入规范配置，导入凭据时自动使用本机 MasterKey 重加密。"),
            )
            .child(
                Checkbox::new("sync-snapshot-include-secrets")
                    .label("导出时包含凭据明文（高敏感，仅限离线加密介质传输）")
                    .checked(self.include_secrets)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.include_secrets = *checked;
                        cx.notify();
                    })),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .when_some(self.status_msg.clone(), |d, msg| {
                d.child(div().text_sm().text_color(cx.theme().foreground).child(msg))
            })
            .child(Textarea::new(&self.payload).h(px(320.)))
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new("sync-snapshot-export")
                                    .label(if self.busy { "处理中…" } else { "导出快照" })
                                    .outline()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.export_now(window, cx);
                                    })),
                            )
                            .when(has_payload, |d| {
                                d.child(
                                    Button::new("sync-snapshot-copy")
                                        .label("复制 JSON")
                                        .icon(IconName::Copy)
                                        .ghost()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let content = this.payload.read(cx).value().to_string();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                content,
                                            ));
                                            this.status_msg = Some("已复制快照 JSON 到剪贴板".into());
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Button::new("sync-snapshot-close").label("关闭").ghost().on_click(
                                |_, window, cx| {
                                    window.close_sheet(cx);
                                },
                            ))
                            .child(
                                Button::new("sync-snapshot-import")
                                    .label("导入到网关")
                                    .primary()
                                    .disabled(self.busy || !has_payload)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_now(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 3. 对等联邦节点 添加 / 编辑抽屉

struct PeerFormSheet {
    tx: UnboundedSender<Command>,
    editing_id: Option<String>,
    id: Entity<InputState>,
    name: Entity<InputState>,
    /// 0 = 自动推断（仅新增），1 = Local，2 = Intranet，3 = External
    zone_idx: usize,
    env: Entity<InputState>,
    inference_url: Entity<InputState>,
    admin_url: Entity<InputState>,
    api_key: Entity<InputState>,
    proxy: Entity<InputState>,
    enabled: bool,
    allow_insecure_http: bool,
    error: Option<String>,
}

fn open_peer_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    existing: Option<PeerInfo>,
) {
    let editing_id = existing.as_ref().map(|p| p.id.clone());
    let zone_idx = match existing.as_ref().map(|p| p.zone) {
        None => 0,
        Some(NetworkZone::Local) => 1,
        Some(NetworkZone::Intranet) => 2,
        Some(NetworkZone::External) | Some(_) => 3,
    };
    let id = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.id.clone()))
            .placeholder("小写字母/数字/-/_，如 office-gpu")
    });
    let name = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.name.clone()))
            .placeholder("展示名，如 公司推理机")
    });
    let env = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.env.clone())
                    .unwrap_or_default(),
            )
            .placeholder("可选环境标签，如 公司 / 家里 / 云端")
    });
    let inference_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .map_or(String::new(), |p| p.inference_url.clone()),
            )
            .placeholder("https://zp.example.com 或 http://10.0.0.5:3625")
    });
    let admin_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.admin_url.clone())
                    .unwrap_or_default(),
            )
            .placeholder("可选：对端管理面地址（仅作桌面直连提示）")
    });
    let api_key = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(if existing.is_some() {
                "留空保持原推理 API Key 不变"
            } else {
                "必填：对端节点签发的推理 API Key（立即加密落盘）"
            })
    });
    let proxy = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.proxy.clone())
                    .unwrap_or_default(),
            )
            .placeholder("留空继承全局，或填 direct / http://127.0.0.1:7897")
    });
    let enabled = existing.as_ref().is_none_or(|p| p.enabled);
    let allow_insecure_http = existing.as_ref().is_some_and(|p| p.allow_insecure_http);
    let title = if editing_id.is_some() {
        "编辑对等联邦节点"
    } else {
        "添加对等联邦节点"
    };
    let focus_target = if editing_id.is_some() {
        name.clone()
    } else {
        id.clone()
    };
    let view = cx.new(|_| PeerFormSheet {
        tx,
        editing_id,
        id,
        name,
        zone_idx,
        env,
        inference_url,
        admin_url,
        api_key,
        proxy,
        enabled,
        allow_insecure_http,
        error: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title(title)
            .child(view.clone())
    });
}

impl PeerFormSheet {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        let inference_url = self.inference_url.read(cx).value().trim().to_string();
        if inference_url.is_empty() {
            self.error = Some("请填写对端推理面地址".into());
            cx.notify();
            return;
        }
        let env_str = self.env.read(cx).value().trim().to_string();
        let env = if env_str.is_empty() {
            None
        } else {
            Some(env_str)
        };
        let admin_str = self.admin_url.read(cx).value().trim().to_string();
        let admin_url = if admin_str.is_empty() {
            None
        } else {
            Some(admin_str)
        };
        let proxy_str = self.proxy.read(cx).value().trim().to_string();
        let proxy = if proxy_str.is_empty() {
            None
        } else {
            Some(proxy_str)
        };
        let api_key_str = self.api_key.read(cx).value().trim().to_string();
        let zone = match self.zone_idx {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };

        if let Some(existing_id) = &self.editing_id {
            let req = UpdatePeerRequest {
                name: if name.is_empty() { None } else { Some(name) },
                zone,
                env,
                inference_url: Some(inference_url),
                admin_url,
                api_key: if api_key_str.is_empty() {
                    None
                } else {
                    Some(api_key_str)
                },
                proxy,
                enabled: Some(self.enabled),
                allow_insecure_http: Some(self.allow_insecure_http),
            };
            let _ = self.tx.send(Command::UpdatePeer {
                id: existing_id.clone(),
                req,
            });
            window.close_sheet(cx);
            return;
        }

        let id = self.id.read(cx).value().trim().to_string();
        if id.is_empty()
            || !id
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            self.error = Some("节点 ID 必填，且仅限小写字母、数字、- 与 _".into());
            cx.notify();
            return;
        }
        if api_key_str.is_empty() {
            self.error = Some("新增节点必须提供对端签发的推理 API Key".into());
            cx.notify();
            return;
        }
        let req = AddPeerRequest {
            id: id.clone(),
            name: if name.is_empty() { id } else { name },
            zone,
            env,
            inference_url,
            admin_url,
            api_key: api_key_str,
            proxy,
            extra_roots: Vec::new(),
            allow_insecure_http: self.allow_insecure_http,
            enabled: self.enabled,
        };
        let _ = self.tx.send(Command::AddPeer(req));
        window.close_sheet(cx);
    }
}

impl Render for PeerFormSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let is_edit = self.editing_id.is_some();
        let zone_opts: &[(usize, &str)] = if is_edit {
            &[(1, "本机"), (2, "内网"), (3, "远端")]
        } else {
            &[(0, "自动推断"), (1, "本机"), (2, "内网"), (3, "远端")]
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("节点别名 ID"))
                            .child(if let Some(eid) = &self.editing_id {
                                div()
                                    .px(px(10.))
                                    .py(px(7.))
                                    .rounded(px(6.))
                                    .bg(cx.theme().muted)
                                    .text_sm()
                                    .text_color(muted)
                                    .child(eid.clone())
                                    .into_any_element()
                            } else {
                                Input::new(&self.id).into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("展示名称"))
                            .child(Input::new(&self.name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("推理面基础地址"))
                    .child(Input::new(&self.inference_url)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("对端推理 API Key"))
                    .child(Input::new(&self.api_key)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("网络安全域"))
                    .child(div().flex().gap(px(6.)).children(zone_opts.iter().map(
                        |(idx, label)| {
                            let idx = *idx;
                            let active = self.zone_idx == idx;
                            Button::new(SharedString::from(format!("peer-zone-{idx}")))
                                .label(*label)
                                .compact()
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.zone_idx = idx;
                                    cx.notify();
                                }))
                        },
                    ))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("环境标签（可选）"))
                            .child(Input::new(&self.env)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("独立代理（可选）"))
                            .child(Input::new(&self.proxy)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("管理面地址提示（可选）"),
                    )
                    .child(Input::new(&self.admin_url)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .child(
                        Checkbox::new("peer-form-enabled")
                            .label("启用该对等节点")
                            .checked(self.enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.enabled = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("peer-form-insecure-http")
                            .label("允许内网明文 HTTP")
                            .checked(self.allow_insecure_http)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.allow_insecure_http = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("peer-form-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.close_sheet(cx);
                            }),
                    )
                    .child(
                        Button::new("peer-form-save")
                            .label(if is_edit {
                                "保存修改"
                            } else {
                                "添加节点"
                            })
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 4. 签发客户端 API Key / 管理 Key 抽屉

struct ApiKeyCreateSheet {
    tx: UnboundedSender<Command>,
    zone_profiles: Vec<ZoneProfile>,
    agents: Vec<String>,
    label: Entity<InputState>,
    agent: Entity<InputState>,
    models: Entity<InputState>,
    allowed_envs: Entity<InputState>,
    selected_profile: Option<String>,
    allow_local: bool,
    allow_intranet: bool,
    allow_external: bool,
    error: Option<String>,
}

fn open_api_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    zone_profiles: Vec<ZoneProfile>,
    agents: Vec<String>,
) {
    let label = cx
        .new(|cx| InputState::new(window, cx).placeholder("备注名称，如 cursor-work 或 my-script"));
    let agent = cx.new(|cx| {
        InputState::new(window, cx).placeholder("可选：绑定 Agent 名称（如 opencode / claude）")
    });
    let models = cx.new(|cx| {
        InputState::new(window, cx).placeholder("可选：允许的模型，逗号分隔（留空为不限）")
    });
    let allowed_envs = cx.new(|cx| {
        InputState::new(window, cx).placeholder("可选：允许的环境标签，逗号分隔（如 公司, 家里）")
    });
    let focus_target = label.clone();
    let view = cx.new(|_| ApiKeyCreateSheet {
        tx,
        zone_profiles,
        agents,
        label,
        agent,
        models,
        allowed_envs,
        selected_profile: None,
        allow_local: false,
        allow_intranet: false,
        allow_external: false,
        error: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(true)
            .title("创建客户端 API Key")
            .child(view.clone())
    });
}

impl Render for ApiKeyCreateSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let profiles = self.zone_profiles.clone();
        let agents = self.agents.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("密钥备注（必填）"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("绑定 Agent（可选）"))
                    .child(Input::new(&self.agent))
                    .when(!agents.is_empty(), |d| {
                        d.child(div().flex().flex_wrap().gap(px(6.)).children(
                            agents.into_iter().map(|ag| {
                                let ag_click = ag.clone();
                                Button::new(SharedString::from(format!("apikey-ag-{ag}")))
                                    .label(ag)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.agent.update(cx, |s, cx| {
                                            s.set_value(ag_click.clone(), window, cx);
                                        });
                                        cx.notify();
                                    }))
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的模型（可选）"),
                    )
                    .child(Input::new(&self.models)),
            )
            .when(!profiles.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_sm()
                                .text_color(fg)
                                .child("绑定安全域策略（可选）"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    Button::new("apikey-zp-none")
                                        .label("不绑定")
                                        .compact()
                                        .when(self.selected_profile.is_none(), |b| b.primary())
                                        .when(self.selected_profile.is_some(), |b| b.outline())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.selected_profile = None;
                                            cx.notify();
                                        })),
                                )
                                .children(profiles.into_iter().map(|zp| {
                                    let active =
                                        self.selected_profile.as_deref() == Some(zp.id.as_str());
                                    let id = zp.id.clone();
                                    let title = if zp.label.trim().is_empty() {
                                        zp.id.clone()
                                    } else {
                                        zp.label.clone()
                                    };
                                    Button::new(SharedString::from(format!("apikey-zp-{id}")))
                                        .label(title)
                                        .compact()
                                        .when(active, |b| b.primary())
                                        .when(!active, |b| b.outline())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_profile = Some(id.clone());
                                            cx.notify();
                                        }))
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的安全域（均不勾选表示不限）"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(
                                Checkbox::new("apikey-z-local")
                                    .label("本机")
                                    .checked(self.allow_local)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_local = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("apikey-z-intranet")
                                    .label("内网")
                                    .checked(self.allow_intranet)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_intranet = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("apikey-z-external")
                                    .label("远端")
                                    .checked(self.allow_external)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_external = *v;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许的环境标签（可选）"),
                    )
                    .child(Input::new(&self.allowed_envs))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("签发后仅展示一次明文，请在设置页顶部横幅复制保存。"),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("apikey-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("apikey-create")
                            .label("签发 API Key")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let label = this.label.read(cx).value().trim().to_string();
                                if label.is_empty() {
                                    this.error = Some("请填写密钥备注名称".into());
                                    cx.notify();
                                    return;
                                }
                                let agent_raw = this.agent.read(cx).value().trim().to_string();
                                let mut allowed_zones = Vec::new();
                                if this.allow_local {
                                    allowed_zones.push(NetworkZone::Local);
                                }
                                if this.allow_intranet {
                                    allowed_zones.push(NetworkZone::Intranet);
                                }
                                if this.allow_external {
                                    allowed_zones.push(NetworkZone::External);
                                }
                                let req = NewKeyRequest {
                                    label,
                                    agent: if agent_raw.is_empty() {
                                        None
                                    } else {
                                        Some(agent_raw)
                                    },
                                    models: split_csv(&this.models.read(cx).value()),
                                    allowed_zones,
                                    allowed_envs: split_csv(&this.allowed_envs.read(cx).value()),
                                    profile: this.selected_profile.clone(),
                                };
                                let _ = this.tx.send(Command::CreateApiKey(req));
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}

struct AdminKeyCreateSheet {
    tx: UnboundedSender<Command>,
    label: Entity<InputState>,
    error: Option<String>,
}

fn open_admin_key_sheet(window: &mut Window, cx: &mut App, tx: UnboundedSender<Command>) {
    let label = cx.new(|cx| {
        InputState::new(window, cx).placeholder("管理 Key 备注，如 remote-desktop 或 ci-ops")
    });
    let focus_target = label.clone();
    let view = cx.new(|_| AdminKeyCreateSheet {
        tx,
        label,
        error: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(440.))
            .overlay_closable(true)
            .title("创建网关管理面 Admin Key")
            .child(view.clone())
    });
}

impl Render for AdminKeyCreateSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(
                "管理面 Admin Key 拥有完整网关管理权限，请仅授予受信任的桌面客户端或自动化工具。",
            ))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("备注名称（必填）"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("adminkey-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("adminkey-create")
                            .label("签发管理 Key")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let label = this.label.read(cx).value().trim().to_string();
                                if label.is_empty() {
                                    this.error = Some("请填写管理 Key 备注名称".into());
                                    cx.notify();
                                    return;
                                }
                                let _ = this.tx.send(Command::CreateAdminKey { label });
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 5. 安全域策略（Zone Profile）新增 / 编辑抽屉

struct ZoneProfileFormSheet {
    tx: UnboundedSender<Command>,
    editing_id: Option<String>,
    id: Entity<InputState>,
    label: Entity<InputState>,
    allow_local: bool,
    allow_intranet: bool,
    allow_external: bool,
    allowed_envs: Entity<InputState>,
    error: Option<String>,
}

fn open_zone_profile_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    existing: Option<ZoneProfile>,
) {
    let editing_id = existing.as_ref().map(|p| p.id.clone());
    let id = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.id.clone()))
            .placeholder("稳定 ID，如 corp-intranet-only")
    });
    let label = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.label.clone()))
            .placeholder("展示名，如 公司仓库 · 仅内网")
    });
    let allowed_envs = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .map_or(String::new(), |p| p.allowed_envs.join(", ")),
            )
            .placeholder("可选：逗号分隔的环境标签，如 公司")
    });
    let allow_local = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::Local));
    let allow_intranet = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::Intranet));
    let allow_external = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::External));
    let title = if editing_id.is_some() {
        "编辑安全域策略"
    } else {
        "新增安全域策略"
    };
    let focus_target = if editing_id.is_some() {
        label.clone()
    } else {
        id.clone()
    };
    let view = cx.new(|_| ZoneProfileFormSheet {
        tx,
        editing_id,
        id,
        label,
        allow_local,
        allow_intranet,
        allow_external,
        allowed_envs,
        error: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(460.))
            .overlay_closable(true)
            .title(title)
            .child(view.clone())
    });
}

impl Render for ZoneProfileFormSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let is_edit = self.editing_id.is_some();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("策略 ID"))
                    .child(if let Some(eid) = &self.editing_id {
                        div()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(cx.theme().muted)
                            .text_sm()
                            .text_color(muted)
                            .child(eid.clone())
                            .into_any_element()
                    } else {
                        Input::new(&self.id).into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("展示名称"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的安全域（均不勾选表示不限）"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(
                                Checkbox::new("zp-local")
                                    .label("本机")
                                    .checked(self.allow_local)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_local = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("zp-intranet")
                                    .label("内网")
                                    .checked(self.allow_intranet)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_intranet = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("zp-external")
                                    .label("远端")
                                    .checked(self.allow_external)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_external = *v;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许的环境标签（可选）"),
                    )
                    .child(Input::new(&self.allowed_envs))
                    .child(
                        div().text_xs().text_color(muted).child(
                            "保存后，所有绑定该策略的客户端 API Key 将立即按新规则实时生效。",
                        ),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("zp-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("zp-save")
                            .label(if is_edit {
                                "保存策略"
                            } else {
                                "创建策略"
                            })
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let id = this
                                    .editing_id
                                    .clone()
                                    .unwrap_or_else(|| this.id.read(cx).value().trim().to_string());
                                if id.is_empty()
                                    || !id.chars().all(|ch| {
                                        ch.is_ascii_lowercase()
                                            || ch.is_ascii_digit()
                                            || ch == '-'
                                            || ch == '_'
                                    })
                                {
                                    this.error =
                                        Some("策略 ID 必填，且仅限小写字母、数字、- 与 _".into());
                                    cx.notify();
                                    return;
                                }
                                let label = this.label.read(cx).value().trim().to_string();
                                let mut allowed_zones = Vec::new();
                                if this.allow_local {
                                    allowed_zones.push(NetworkZone::Local);
                                }
                                if this.allow_intranet {
                                    allowed_zones.push(NetworkZone::Intranet);
                                }
                                if this.allow_external {
                                    allowed_zones.push(NetworkZone::External);
                                }
                                let profile = ZoneProfile {
                                    id,
                                    label,
                                    allowed_zones,
                                    allowed_envs: split_csv(&this.allowed_envs.read(cx).value()),
                                };
                                if this.editing_id.is_some() {
                                    let _ = this.tx.send(Command::UpdateZoneProfile(profile));
                                } else {
                                    let _ = this.tx.send(Command::AddZoneProfile(profile));
                                }
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}
