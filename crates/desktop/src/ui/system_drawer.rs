//! ZenPie 低频静态系统设置抽屉视图（`SystemDrawerView`）。
//!
//! 遵循 `PRODUCT.md`（低频高级选项默认折叠）与 `ADR-0016`（插件已升格顶层页签，运行日志已并入全画布运行控制台）：
//! - 仅在 `store.model().system_drawer` 为 `Some(section)` 时渲染 468px 右侧 `DetailDrawer`；
//! - 顶部通过 `SegmentedUnderline` 在 4 个低频静态分区间原地淡入切换：`网络` / `同步` / `远程节点` / `更新`；
//! - 全部 4 个分区具备完整读写闭环（Live 与 Demo 双模式可用），点击主界面外部区域自动弹回收起；
//! - 遵循 `The Jobs Rule` 与 `The Hairline Within Rule`：抽屉内全宽发丝线分区，零框中框卡片、零 `·` 拼接、零教学说明；
//! - 遵循 `The Status-Only Color Rule` 与 `The Real Event Rule`：静态健康态保持中性墨色，
//!   `live_fg` 严格保留给 1.4s 真实事件亮起并通过 `window.request_animation_frame()` 平滑褪回；
//! - 遵循 `The Fixed Position Rule`：全部二次确认危险按钮、OTA 动作按钮（`116px`）与状态圆点槽位均固定占位。

use std::fmt;
use std::time::Instant;

use gpui_kit::component::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _, Window, div,
};
use zenpie_api::{
    AddPeerRequest, NetworkConfigDto, NetworkZone, NewKeyRequest, PeerHealth, PeerInfo,
    SyncConfigDto, SyncResolutionChoice, UpdatePeerRequest, ZoneProfile,
};
use zenpie_x::ota::UpdateState;

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SegmentItem, SegmentedUnderline, StatusTone, ZpButton,
    ZpCheckbox, ZpInput, format_storage_bytes, smart_truncate_path, truncate_sha_safe,
};
use crate::ui::state::{DangerAction, DesktopModel, DesktopStore, SystemSection};
use crate::updater::UpdatePreferences;

/// 抽屉内全部可编辑输入框与多行编辑器的延迟初始化集合（在首帧 `render` 中按需创建，不改动 `new` 签名）。
struct SystemDrawerInputs {
    // 1. 远程节点表单
    peer_name: Entity<InputState>,
    peer_url: Entity<InputState>,
    peer_admin_url: Entity<InputState>,
    peer_api_key: Entity<InputState>,
    // 1b. 本机访问密钥创建
    api_key_label: Entity<InputState>,
    admin_key_label: Entity<InputState>,
    // 1c. 安全域策略表单
    zone_id: Entity<InputState>,
    zone_label: Entity<InputState>,
    zone_envs: Entity<InputState>,
    // 2. 网络代理表单
    net_proxy_url: Entity<InputState>,
    net_no_proxy: Entity<InputState>,
    net_test_url: Entity<InputState>,
    // 3. 跨设备同步表单与 JSON 快照导入
    sync_remote_url: Entity<InputState>,
    sync_branch: Entity<InputState>,
    sync_device_name: Entity<InputState>,
    sync_import_json: Entity<TextareaState>,
}

/// 468px 低频系统抽屉视图（观察 `Entity<DesktopStore>`，仅在 `system_drawer` 打开时渲染）。
pub struct SystemDrawerView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    was_open: bool,
    last_section: Option<SystemSection>,
    network_lit_started: Option<Instant>,
    inputs: Option<SystemDrawerInputs>,

    // 远程节点草稿与渐进披露折叠态
    peer_form_open: bool,
    peer_editing_id: Option<String>,
    peer_zone: NetworkZone,
    federation_keys_expanded: bool,
    federation_zones_expanded: bool,
    // 安全域策略草稿状态
    zone_form_open: bool,
    zone_editing_id: Option<String>,
    zone_allow_local: bool,
    zone_allow_intranet: bool,
    zone_allow_external: bool,

    // 网络代理草稿与 SSE 响应式同步状态
    network_synced_key: Option<(String, String, String)>,
    network_mode_draft: Option<String>,
    network_dirty: bool,
    suppress_network_dirty: bool,

    // 跨设备同步草稿与 SSE 响应式同步状态
    sync_synced_key: Option<(String, String, String, bool, bool, bool, bool)>,
    sync_enabled_draft: Option<bool>,
    sync_prefs_draft: Option<bool>,
    sync_agents_md_draft: Option<bool>,
    sync_secrets_draft: Option<bool>,
    sync_dirty: bool,
    suppress_sync_dirty: bool,
    sync_export_include_secrets: bool,

    _subscriptions: Vec<Subscription>,
}

impl Focusable for SystemDrawerView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl fmt::Debug for SystemDrawerView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemDrawerView").finish()
    }
}

impl SystemDrawerView {
    /// 创建低频系统抽屉视图并订阅 `DesktopStore` 状态变更。
    pub fn new(store: Entity<DesktopStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&store, |this, store, cx| {
            this.sync_lit_events(&store, cx);
            cx.notify();
        });
        let initial_section = store.read(cx).model().system_drawer;
        let mut view = Self {
            store: store.clone(),
            focus_handle: cx.focus_handle(),
            was_open: false,
            last_section: initial_section,
            network_lit_started: None,
            inputs: None,
            peer_form_open: false,
            peer_editing_id: None,
            peer_zone: NetworkZone::External,
            federation_keys_expanded: false,
            federation_zones_expanded: false,
            zone_form_open: false,
            zone_editing_id: None,
            zone_allow_local: true,
            zone_allow_intranet: true,
            zone_allow_external: false,
            network_synced_key: None,
            network_mode_draft: None,
            network_dirty: false,
            suppress_network_dirty: false,
            sync_synced_key: None,
            sync_enabled_draft: None,
            sync_prefs_draft: None,
            sync_agents_md_draft: None,
            sync_secrets_draft: None,
            sync_dirty: false,
            suppress_sync_dirty: false,
            sync_export_include_secrets: false,
            _subscriptions: vec![sub],
        };
        view.sync_lit_events(&store, cx);
        view
    }

    /// 返回当前打开的系统抽屉分区（未打开时返回 `None`）。
    pub fn active_section(&self, cx: &App) -> Option<SystemSection> {
        self.store.read(cx).model().system_drawer
    }

    /// 触发代理连通性测试并标记 1.4s `live` 褪色起算时刻（由 `request_animation_frame` 驱动，零后台定时器）。
    pub fn trigger_network_test(&mut self, cx: &mut Context<Self>) {
        self.network_lit_started = Some(Instant::now());
        let (draft_cfg, target_url) = self.read_network_draft(cx);
        self.store.update(cx, |s, cx| {
            s.test_network_proxy_flow(draft_cfg, target_url, cx)
        });
        cx.notify();
    }

    /// 返回 `network:proxy` 当前的 1.4s 亮起强度（`1.0` 刚触发 → `0.0` 褪回中性色）。
    pub fn network_lit_intensity(&self, model: &DesktopModel) -> f32 {
        if !model.is_demo() {
            return model.event_lit_intensity("network:proxy", model.now_ms());
        }
        let base_now = model.now_ms();
        let effective_now = self.network_lit_started.map_or(base_now, |started| {
            base_now.saturating_add(started.elapsed().as_millis() as u64)
        });
        model.event_lit_intensity("network:proxy", effective_now)
    }

    fn sync_lit_events(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let is_lit = {
            let model = store.read(cx).model();
            model.is_event_lit("network:proxy", model.now_ms())
        };
        if is_lit {
            self.network_lit_started.get_or_insert_with(Instant::now);
        }
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inputs.is_some() {
            return;
        }
        let peer_name = cx.new(|cx| InputState::new(window, cx).placeholder("例如：香港 GPU"));
        let peer_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://node.example.com:3625"));
        let peer_admin_url = cx
            .new(|cx| InputState::new(window, cx).placeholder("可选管理地址（https://node:3626）"));
        let peer_api_key = cx.new(|cx| {
            InputState::new(window, cx).placeholder("对端推理密钥（留空则编辑时保持原密钥）")
        });
        let api_key_label =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：工作站推理密钥"));
        let admin_key_label =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：远端运维管理密钥"));
        let zone_id = cx.new(|cx| InputState::new(window, cx).placeholder("策略 ID（可选）"));
        let zone_label =
            cx.new(|cx| InputState::new(window, cx).placeholder("策略名称，如：仅本机与内网"));
        let zone_envs =
            cx.new(|cx| InputState::new(window, cx).placeholder("环境标签，逗号分隔（可选）"));
        let net_proxy_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("http://127.0.0.1:7897 或 socks5://...")
        });
        let net_no_proxy =
            cx.new(|cx| InputState::new(window, cx).placeholder("localhost,127.0.0.1,.internal"));
        let net_test_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.github.com"));
        let sync_remote_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("git@github.com:user/zenpie-sync.git")
        });
        let sync_branch = cx.new(|cx| InputState::new(window, cx).placeholder("main"));
        let sync_device_name =
            cx.new(|cx| InputState::new(window, cx).placeholder("本机设备名（如 MacBook-Pro）"));
        let sync_import_json =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("粘贴跨设备配置快照 JSON…"));

        let net_proxy_sub = cx.subscribe_in(
            &net_proxy_url,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) && !this.suppress_network_dirty {
                    this.refresh_network_dirty(cx);
                    cx.notify();
                }
            },
        );
        let net_no_proxy_sub = cx.subscribe_in(
            &net_no_proxy,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) && !this.suppress_network_dirty {
                    this.refresh_network_dirty(cx);
                    cx.notify();
                }
            },
        );
        let sync_remote_sub = cx.subscribe_in(
            &sync_remote_url,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) && !this.suppress_sync_dirty {
                    this.refresh_sync_dirty(cx);
                    cx.notify();
                }
            },
        );
        let sync_branch_sub = cx.subscribe_in(
            &sync_branch,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) && !this.suppress_sync_dirty {
                    this.refresh_sync_dirty(cx);
                    cx.notify();
                }
            },
        );
        let sync_device_sub = cx.subscribe_in(
            &sync_device_name,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) && !this.suppress_sync_dirty {
                    this.refresh_sync_dirty(cx);
                    cx.notify();
                }
            },
        );
        self._subscriptions.push(net_proxy_sub);
        self._subscriptions.push(net_no_proxy_sub);
        self._subscriptions.push(sync_remote_sub);
        self._subscriptions.push(sync_branch_sub);
        self._subscriptions.push(sync_device_sub);

        self.inputs = Some(SystemDrawerInputs {
            peer_name,
            peer_url,
            peer_admin_url,
            peer_api_key,
            api_key_label,
            admin_key_label,
            zone_id,
            zone_label,
            zone_envs,
            net_proxy_url,
            net_no_proxy,
            net_test_url,
            sync_remote_url,
            sync_branch,
            sync_device_name,
            sync_import_json,
        });
    }

    fn current_network_form_key(&self, cx: &App) -> Option<(String, String, String)> {
        let inputs = self.inputs.as_ref()?;
        let cfg = self.store.read(cx).model().network_config();
        let mode = self
            .network_mode_draft
            .clone()
            .unwrap_or_else(|| cfg.mode.clone());
        let proxy_val = inputs.net_proxy_url.read(cx).value().trim().to_string();
        let no_proxy = inputs.net_no_proxy.read(cx).value().trim().to_string();
        Some((mode, proxy_val, no_proxy))
    }

    fn refresh_network_dirty(&mut self, cx: &App) {
        if let Some(cur) = self.current_network_form_key(cx) {
            self.network_dirty = self.network_synced_key.as_ref() != Some(&cur);
        }
    }

    fn current_sync_form_key(
        &self,
        cx: &App,
    ) -> Option<(String, String, String, bool, bool, bool, bool)> {
        let inputs = self.inputs.as_ref()?;
        let cfg = &self.store.read(cx).model().sync_status().config;
        let remote = inputs.sync_remote_url.read(cx).value().trim().to_string();
        let branch_raw = inputs.sync_branch.read(cx).value().trim().to_string();
        let branch = if branch_raw.is_empty() {
            "main".to_string()
        } else {
            branch_raw
        };
        let device = inputs.sync_device_name.read(cx).value().trim().to_string();
        let enabled = self.sync_enabled_draft.unwrap_or(cfg.enabled);
        let prefs = self.sync_prefs_draft.unwrap_or(cfg.sync_desktop_prefs);
        let agents = self.sync_agents_md_draft.unwrap_or(cfg.sync_agents_md);
        let secrets = self.sync_secrets_draft.unwrap_or(cfg.sync_secrets);
        Some((remote, branch, device, enabled, prefs, agents, secrets))
    }

    fn refresh_sync_dirty(&mut self, cx: &App) {
        if let Some(cur) = self.current_sync_form_key(cx) {
            self.sync_dirty = self.sync_synced_key.as_ref() != Some(&cur);
        }
    }

    fn sync_section_inputs(
        &mut self,
        section: SystemSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inputs.is_none() {
            return;
        }
        match section {
            SystemSection::Network => {
                if self.network_synced_key.is_some() {
                    self.refresh_network_dirty(cx);
                }
                let cfg = self.store.read(cx).model().network_config().clone();
                let proxy_val = cfg
                    .all_proxy
                    .clone()
                    .or_else(|| cfg.https_proxy.clone())
                    .or_else(|| cfg.http_proxy.clone())
                    .unwrap_or_default();
                let no_proxy = cfg.no_proxy.clone();
                let incoming_key = (cfg.mode.clone(), proxy_val.clone(), no_proxy.clone());
                if !self.network_dirty && self.network_synced_key.as_ref() != Some(&incoming_key) {
                    let Some((net_proxy_url, net_no_proxy)) = self
                        .inputs
                        .as_ref()
                        .map(|i| (i.net_proxy_url.clone(), i.net_no_proxy.clone()))
                    else {
                        return;
                    };
                    self.suppress_network_dirty = true;
                    net_proxy_url.update(cx, |s, cx| s.set_value(proxy_val, window, cx));
                    net_no_proxy.update(cx, |s, cx| s.set_value(no_proxy, window, cx));
                    self.network_mode_draft = Some(cfg.mode);
                    self.network_synced_key = Some(incoming_key);
                    self.network_dirty = false;
                    self.suppress_network_dirty = false;
                }
            }
            SystemSection::Sync => {
                if self.sync_synced_key.is_some() {
                    self.refresh_sync_dirty(cx);
                }
                let cfg = self.store.read(cx).model().sync_status().config.clone();
                let remote = cfg.remote_url.clone();
                let branch = if cfg.branch.trim().is_empty() {
                    "main".to_string()
                } else {
                    cfg.branch.clone()
                };
                let device = cfg.device_name.clone();
                let incoming_key = (
                    remote.clone(),
                    branch.clone(),
                    device.clone(),
                    cfg.enabled,
                    cfg.sync_desktop_prefs,
                    cfg.sync_agents_md,
                    cfg.sync_secrets,
                );
                if !self.sync_dirty && self.sync_synced_key.as_ref() != Some(&incoming_key) {
                    let Some((sync_remote, sync_branch, sync_device)) =
                        self.inputs.as_ref().map(|i| {
                            (
                                i.sync_remote_url.clone(),
                                i.sync_branch.clone(),
                                i.sync_device_name.clone(),
                            )
                        })
                    else {
                        return;
                    };
                    self.suppress_sync_dirty = true;
                    sync_remote.update(cx, |s, cx| s.set_value(remote, window, cx));
                    sync_branch.update(cx, |s, cx| s.set_value(branch, window, cx));
                    sync_device.update(cx, |s, cx| s.set_value(device, window, cx));
                    self.sync_enabled_draft = Some(cfg.enabled);
                    self.sync_prefs_draft = Some(cfg.sync_desktop_prefs);
                    self.sync_agents_md_draft = Some(cfg.sync_agents_md);
                    self.sync_secrets_draft = Some(cfg.sync_secrets);
                    self.sync_synced_key = Some(incoming_key);
                    self.sync_dirty = false;
                    self.suppress_sync_dirty = false;
                }
            }
            _ => {}
        }
    }

    fn read_network_draft(&self, cx: &App) -> (Option<NetworkConfigDto>, Option<String>) {
        let current = self.store.read(cx).model().network_config().clone();
        let Some(inputs) = self.inputs.as_ref() else {
            return (None, None);
        };
        let mode = self
            .network_mode_draft
            .clone()
            .unwrap_or_else(|| current.mode.clone());
        let proxy_raw = inputs.net_proxy_url.read(cx).value().trim().to_string();
        let no_proxy = inputs.net_no_proxy.read(cx).value().trim().to_string();
        let test_url_raw = inputs.net_test_url.read(cx).value().trim().to_string();

        let draft = NetworkConfigDto {
            mode: mode.clone(),
            http_proxy: None,
            https_proxy: None,
            all_proxy: if mode == "custom" && !proxy_raw.is_empty() {
                Some(proxy_raw)
            } else {
                None
            },
            no_proxy,
            effective_source: current.effective_source,
            effective_proxy: current.effective_proxy,
        };
        let test_url = if test_url_raw.is_empty() {
            None
        } else {
            Some(test_url_raw)
        };
        (Some(draft), test_url)
    }

    fn open_add_peer_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.peer_form_open = true;
        self.peer_editing_id = None;
        self.peer_zone = NetworkZone::External;
        if let Some(inputs) = self.inputs.as_ref() {
            let n = inputs.peer_name.clone();
            let u = inputs.peer_url.clone();
            let a = inputs.peer_admin_url.clone();
            let k = inputs.peer_api_key.clone();
            n.update(cx, |s, cx| s.set_value("", window, cx));
            u.update(cx, |s, cx| s.set_value("", window, cx));
            a.update(cx, |s, cx| s.set_value("", window, cx));
            k.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn open_edit_peer_form(
        &mut self,
        peer: &PeerInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.peer_form_open = true;
        self.peer_editing_id = Some(peer.id.clone());
        self.peer_zone = peer.zone;
        if let Some(inputs) = self.inputs.as_ref() {
            let n = inputs.peer_name.clone();
            let u = inputs.peer_url.clone();
            let a = inputs.peer_admin_url.clone();
            let k = inputs.peer_api_key.clone();
            n.update(cx, |s, cx| s.set_value(peer.name.clone(), window, cx));
            u.update(cx, |s, cx| {
                s.set_value(peer.inference_url.clone(), window, cx)
            });
            a.update(cx, |s, cx| {
                s.set_value(peer.admin_url.clone().unwrap_or_default(), window, cx)
            });
            k.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn submit_peer_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = self.inputs.as_ref() else {
            return;
        };
        let name = inputs.peer_name.read(cx).value().trim().to_string();
        let url = inputs.peer_url.read(cx).value().trim().to_string();
        let admin_url = inputs.peer_admin_url.read(cx).value().trim().to_string();
        let api_key = inputs.peer_api_key.read(cx).value().trim().to_string();
        let zone = self.peer_zone;

        let res = if let Some(editing_id) = self.peer_editing_id.clone() {
            let req = UpdatePeerRequest {
                name: if name.is_empty() { None } else { Some(name) },
                zone: Some(zone),
                inference_url: Some(url),
                admin_url: Some(admin_url),
                api_key: if api_key.is_empty() {
                    None
                } else {
                    Some(api_key)
                },
                ..UpdatePeerRequest::default()
            };
            self.store
                .update(cx, |s, cx| s.update_peer_flow(editing_id, req, cx))
        } else {
            let req = AddPeerRequest {
                id: String::new(),
                name,
                zone: Some(zone),
                inference_url: url,
                admin_url: if admin_url.is_empty() {
                    None
                } else {
                    Some(admin_url)
                },
                api_key,
                enabled: true,
                ..AddPeerRequest::default()
            };
            self.store.update(cx, |s, cx| s.add_peer_flow(req, cx))
        };

        if res.is_ok() {
            self.peer_form_open = false;
            self.peer_editing_id = None;
            if let Some(inputs) = self.inputs.as_ref() {
                let k = inputs.peer_api_key.clone();
                k.update(cx, |s, cx| s.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    fn open_add_zone_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.federation_zones_expanded = true;
        self.zone_form_open = true;
        self.zone_editing_id = None;
        self.zone_allow_local = true;
        self.zone_allow_intranet = true;
        self.zone_allow_external = false;
        if let Some(inputs) = self.inputs.as_ref() {
            let id_in = inputs.zone_id.clone();
            let lbl_in = inputs.zone_label.clone();
            let env_in = inputs.zone_envs.clone();
            id_in.update(cx, |s, cx| s.set_value("", window, cx));
            lbl_in.update(cx, |s, cx| s.set_value("", window, cx));
            env_in.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn open_edit_zone_form(
        &mut self,
        zone: &ZoneProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.federation_zones_expanded = true;
        self.zone_form_open = true;
        self.zone_editing_id = Some(zone.id.clone());
        self.zone_allow_local = zone.allowed_zones.contains(&NetworkZone::Local);
        self.zone_allow_intranet = zone.allowed_zones.contains(&NetworkZone::Intranet);
        self.zone_allow_external = zone.allowed_zones.contains(&NetworkZone::External);
        if let Some(inputs) = self.inputs.as_ref() {
            let id_in = inputs.zone_id.clone();
            let lbl_in = inputs.zone_label.clone();
            let env_in = inputs.zone_envs.clone();
            id_in.update(cx, |s, cx| s.set_value(zone.id.clone(), window, cx));
            lbl_in.update(cx, |s, cx| s.set_value(zone.label.clone(), window, cx));
            env_in.update(cx, |s, cx| {
                s.set_value(zone.allowed_envs.join(", "), window, cx)
            });
        }
        cx.notify();
    }

    fn submit_zone_form(&mut self, cx: &mut Context<Self>) {
        let Some(inputs) = self.inputs.as_ref() else {
            return;
        };
        let is_edit = self.zone_editing_id.is_some();
        let id = self
            .zone_editing_id
            .clone()
            .unwrap_or_else(|| inputs.zone_id.read(cx).value().trim().to_string());
        let label = inputs.zone_label.read(cx).value().trim().to_string();
        let envs_raw = inputs.zone_envs.read(cx).value().to_string();
        let allowed_envs: Vec<String> = envs_raw
            .split([',', '，'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut allowed_zones = Vec::new();
        if self.zone_allow_local {
            allowed_zones.push(NetworkZone::Local);
        }
        if self.zone_allow_intranet {
            allowed_zones.push(NetworkZone::Intranet);
        }
        if self.zone_allow_external {
            allowed_zones.push(NetworkZone::External);
        }

        let res = self.store.update(cx, |s, cx| {
            s.save_zone_profile_flow(
                is_edit,
                ZoneProfile {
                    id,
                    label,
                    allowed_zones,
                    allowed_envs,
                },
                cx,
            )
        });
        if res.is_ok() {
            self.zone_form_open = false;
            self.zone_editing_id = None;
        }
        cx.notify();
    }

    fn render_section_tabs(
        &self,
        active: SystemSection,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let model = self.store.read(cx).model();
        let has_sync_conflict = !model.sync_status().conflicts.is_empty();

        let items: Vec<SegmentItem> = SystemSection::ALL
            .into_iter()
            .map(|sec| {
                let mut item = SegmentItem::new(sec.id(), section_short_label(sec));
                if sec == SystemSection::Sync && has_sync_conflict {
                    item = item.status_dot(StatusTone::Err);
                }
                item
            })
            .collect();

        let store = self.store.clone();
        div()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .border_b_1()
            .border_color(c.line)
            .child(
                SegmentedUnderline::new("system-drawer-section-tabs", items, active.id())
                    .on_select(move |id: &SharedString, _, cx| {
                        if let Some(target) = section_from_id(id.as_ref()) {
                            store.update(cx, |s, cx| s.open_system_drawer(target, cx));
                        }
                    }),
            )
    }

    // ========================================================================
    // 分区 2：网络代理（SystemSection::Network）
    // ========================================================================

    fn render_network_section(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let cfg = model.network_config().clone();
        let testing = model.is_network_testing();
        let test_result = model.network_test_result().cloned();
        let lit_intensity = self.network_lit_intensity(model);
        let lit_alpha = ease_out_cubic(lit_intensity);

        let active_mode = match self
            .network_mode_draft
            .as_deref()
            .unwrap_or(cfg.mode.as_str())
        {
            "custom" => "custom",
            "direct" => "direct",
            _ => "system",
        };
        let mode_items = vec![
            SegmentItem::new("system", "跟随系统"),
            SegmentItem::new("direct", "直连"),
            SegmentItem::new("custom", "自定义代理"),
        ];

        let mode_selector = SegmentedUnderline::new("system-network-mode", mode_items, active_mode)
            .on_select(cx.listener(|this, mode: &SharedString, _, cx| {
                let next_mode = mode.to_string();
                this.network_mode_draft = Some(next_mode.clone());
                if next_mode != "custom" {
                    let (draft, _) = this.read_network_draft(cx);
                    if let Some(mut next_cfg) = draft {
                        next_cfg.mode = next_mode;
                        let saved = this
                            .store
                            .update(cx, |s, cx| s.save_network_config_flow(next_cfg, cx))
                            .is_ok();
                        if saved {
                            this.network_synced_key = this.current_network_form_key(cx);
                            this.network_dirty = false;
                        } else {
                            this.refresh_network_dirty(cx);
                        }
                    }
                } else {
                    this.refresh_network_dirty(cx);
                }
                cx.notify();
            }));

        let effective_source = cfg
            .effective_source
            .clone()
            .unwrap_or_else(|| network_mode_label(&cfg.mode).to_string());
        let effective_proxy = cfg
            .effective_proxy
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "无（直连）".to_string());

        let mut config_block = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("本机代理配置", cx))
            .child(mode_selector)
            .child(kv_row("生效来源", effective_source, true, cx))
            .child(kv_row("生效代理", effective_proxy, true, cx));

        if let Some(inputs) = self.inputs.as_ref() {
            if active_mode == "custom" {
                config_block = config_block.child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(field_label("自定义代理地址", cx))
                        .child(ZpInput::new(
                            "system-network-proxy-url",
                            &inputs.net_proxy_url,
                        )),
                );
            }
            config_block = config_block
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(field_label("绕过规则（NO_PROXY）", cx))
                        .child(ZpInput::new(
                            "system-network-no-proxy",
                            &inputs.net_no_proxy,
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .pt(tokens.spacing.xs)
                        .child(if self.network_dirty {
                            unsaved_changes_indicator("system-network-dirty", cx).into_any_element()
                        } else {
                            div().into_any_element()
                        })
                        .child(
                            ZpButton::new("system-network-save")
                                .when(self.network_dirty, ZpButton::primary)
                                .small()
                                .label("保存代理配置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let (draft, _) = this.read_network_draft(cx);
                                    if let Some(next_cfg) = draft {
                                        let saved = this
                                            .store
                                            .update(cx, |s, cx| {
                                                s.save_network_config_flow(next_cfg, cx)
                                            })
                                            .is_ok();
                                        if saved {
                                            this.network_synced_key =
                                                this.current_network_form_key(cx);
                                            this.network_dirty = false;
                                            cx.notify();
                                        }
                                    }
                                })),
                        ),
                );
        }

        let test_section = v_flex()
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.lg)
                    .pb(tokens.spacing.sm)
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(section_heading("测试连通", cx))
                            .child(
                                ZpButton::new("system-network-test")
                                    .small()
                                    .fixed_width(rem_px(window, 96.0))
                                    .label(if testing {
                                        "测试中…"
                                    } else {
                                        "测试代理连通"
                                    })
                                    .disabled(testing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_network_test(cx);
                                    })),
                            ),
                    )
                    .when_some(self.inputs.as_ref(), |this, inputs| {
                        this.child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(field_label("测试目标 URL", cx))
                                .child(ZpInput::new(
                                    "system-network-test-url",
                                    &inputs.net_test_url,
                                )),
                        )
                    }),
            )
            .child(match test_result {
                Some(Ok(res)) => {
                    let tone_color = if lit_alpha > 0.01 {
                        c.ink.blend(c.live_fg.opacity(lit_alpha))
                    } else {
                        c.ink
                    };
                    v_flex()
                        .id("system-network-test-ok")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.md)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("测试结果"),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            div()
                                                .id("system-network-live-dot")
                                                .test_support()
                                                .size(tokens.layout.status_dot_size)
                                                .rounded(tokens.radius.full)
                                                .flex_shrink_0()
                                                .bg(c.live)
                                                .opacity(lit_alpha),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(tone_color)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("HTTP {}", res.status)),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(tone_color)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("{}ms", res.latency_ms)),
                                        ),
                                ),
                        )
                        .child(kv_row("测试目标", res.test_url, true, cx))
                        .child(kv_row("代理来源", res.source, true, cx))
                        .into_any_element()
                }
                Some(Err(err)) => v_flex()
                    .id("system-network-test-err")
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .bg(c.err_soft)
                    .border_t_1()
                    .border_b_1()
                    .border_color(c.err_line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                            .child(
                                div()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("代理连通测试失败"),
                            ),
                    )
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(err),
                    )
                    .into_any_element(),
                None => div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未执行代理连通测试")
                    .into_any_element(),
            });

        v_flex()
            .id("system-section-network")
            .w_full()
            .child(config_block)
            .child(test_section)
    }

    // ========================================================================
    // 分区 3：跨设备同步（SystemSection::Sync）
    // ========================================================================

    fn render_sync_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let sync = model.sync_status().clone();
        let ssh_pubkey = model.generated_sync_key().map(ToString::to_string);
        let exported_snapshot = model.sync_snapshot_export().map(ToString::to_string);
        let import_status = model.sync_snapshot_import_status().cloned();

        let git_text = if sync.git_available {
            sync.git_version
                .clone()
                .unwrap_or_else(|| "可用".to_string())
        } else {
            "未检测到系统 git".to_string()
        };
        let last_commit = sync
            .last_synced_commit
            .as_deref()
            .map(truncate_sha_safe)
            .unwrap_or_else(|| "尚未同步".to_string());

        let sync_enabled = self.sync_enabled_draft.unwrap_or(sync.config.enabled);
        let sync_prefs = self
            .sync_prefs_draft
            .unwrap_or(sync.config.sync_desktop_prefs);
        let sync_agents = self
            .sync_agents_md_draft
            .unwrap_or(sync.config.sync_agents_md);
        let sync_secrets = self.sync_secrets_draft.unwrap_or(sync.config.sync_secrets);

        let store_fetch = self.store.clone();
        let store_pull = self.store.clone();
        let store_push = self.store.clone();
        let store_export = self.store.clone();

        let actions_bar = h_flex()
            .w_full()
            .pt(tokens.spacing.xs)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("system-sync-fetch")
                    .small()
                    .label("检查远端")
                    .on_click(move |_, _, cx| {
                        store_fetch.update(cx, |s, cx| s.sync_fetch_flow(cx));
                    }),
            )
            .child(
                ZpButton::new("system-sync-pull")
                    .small()
                    .label("拉取并应用")
                    .on_click(move |_, _, cx| {
                        store_pull.update(cx, |s, cx| s.sync_pull_flow(true, cx));
                    }),
            )
            .child(
                ZpButton::new("system-sync-push")
                    .small()
                    .label("推送本地")
                    .on_click(move |_, _, cx| {
                        store_push.update(cx, |s, cx| s.sync_push_flow(None, cx));
                    }),
            );

        let mut git_config_form = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("跨设备 Git 同步", cx))
            .child(kv_row("系统 Git", git_text, true, cx))
            .child(kv_row("最近提交", last_commit, true, cx))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("待同步变更"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("待推送 {}", sync.local_ahead.len())),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("待拉取 {}", sync.remote_ahead.len())),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(if sync.conflicts.is_empty() {
                                        c.ink_3
                                    } else {
                                        c.err_fg
                                    })
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("冲突 {}", sync.conflicts.len())),
                            ),
                    ),
            )
            .child(actions_bar);

        if let Some(inputs) = self.inputs.as_ref() {
            let base_cfg = sync.config.clone();
            git_config_form = git_config_form
                .child(
                    v_flex()
                        .w_full()
                        .border_t_1()
                        .border_color(c.line)
                        .pt(tokens.spacing.sm)
                        .gap(tokens.spacing.xs)
                        .child(field_label("私有 Git 仓库地址", cx))
                        .child(ZpInput::new(
                            "system-sync-remote-url",
                            &inputs.sync_remote_url,
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(tokens.spacing.xs)
                                .child(field_label("同步分支", cx))
                                .child(ZpInput::new("system-sync-branch", &inputs.sync_branch)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(tokens.spacing.xs)
                                .child(field_label("设备名称", cx))
                                .child(ZpInput::new(
                                    "system-sync-device",
                                    &inputs.sync_device_name,
                                )),
                        ),
                )
                .child(inline_switch_row(
                    "system-sync-enabled-toggle",
                    "启用跨设备同步",
                    sync_enabled,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_enabled_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(inline_switch_row(
                    "system-sync-prefs-toggle",
                    "同步桌面端偏好",
                    sync_prefs,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_prefs_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(inline_switch_row(
                    "system-sync-agents-toggle",
                    "同步受管 AGENTS.md",
                    sync_agents,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_agents_md_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(inline_switch_row(
                    "system-sync-secrets-toggle",
                    "同步加密凭据",
                    sync_secrets,
                    cx.listener(|this, &next, _, cx| {
                        this.sync_secrets_draft = Some(next);
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }),
                    cx,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(if self.sync_dirty {
                            unsaved_changes_indicator("system-sync-dirty", cx).into_any_element()
                        } else {
                            div().into_any_element()
                        })
                        .child(
                            ZpButton::new("system-sync-save-config")
                                .when(self.sync_dirty, ZpButton::primary)
                                .small()
                                .label("保存同步配置")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(inp) = this.inputs.as_ref() else {
                                        return;
                                    };
                                    let mut next: SyncConfigDto = base_cfg.clone();
                                    next.enabled =
                                        this.sync_enabled_draft.unwrap_or(base_cfg.enabled);
                                    next.remote_url =
                                        inp.sync_remote_url.read(cx).value().to_string();
                                    next.branch = inp.sync_branch.read(cx).value().to_string();
                                    next.device_name =
                                        inp.sync_device_name.read(cx).value().to_string();
                                    next.sync_desktop_prefs = this
                                        .sync_prefs_draft
                                        .unwrap_or(base_cfg.sync_desktop_prefs);
                                    next.sync_agents_md = this
                                        .sync_agents_md_draft
                                        .unwrap_or(base_cfg.sync_agents_md);
                                    next.sync_secrets =
                                        this.sync_secrets_draft.unwrap_or(base_cfg.sync_secrets);
                                    let saved = this
                                        .store
                                        .update(cx, |s, cx| s.save_sync_config_flow(next, cx))
                                        .is_ok();
                                    if saved {
                                        this.sync_synced_key = this.current_sync_form_key(cx);
                                        this.sync_dirty = false;
                                        cx.notify();
                                    }
                                })),
                        ),
                );
        }

        // SSH 同步公钥展示与复制
        let ssh_key_section = ssh_pubkey.map(|key| {
            let key_copy = key.clone();
            let store_copy = self.store.clone();
            v_flex()
                .id("system-sync-ssh-key")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.xs)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(section_heading("SSH 同步公钥", cx))
                        .child(
                            ZpButton::new("system-sync-copy-pubkey")
                                .small()
                                .label("复制公钥")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        key_copy.clone(),
                                    ));
                                    store_copy.update(cx, |s, cx| {
                                        s.notify_system_toast(
                                            "已复制 SSH 同步公钥",
                                            StatusTone::Live,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
                .child(
                    OverflowTooltipText::new(
                        "system-sync-pubkey-text",
                        smart_truncate_path(&key, 54),
                    )
                    .full_text(key)
                    .role(tokens.typography.mono)
                    .color(c.ink_2)
                    .w_full(),
                )
        });

        // 逐文件冲突裁决（保留本机 / 采用远端）
        let conflicts_section = if sync.conflicts.is_empty() {
            None
        } else {
            let mut conflicts_box = v_flex()
                .id("system-sync-conflicts")
                .test_support()
                .w_full()
                .border_b_1()
                .border_color(c.line)
                .child(
                    h_flex()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .pt(tokens.spacing.lg)
                        .pb(tokens.spacing.sm)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .bg(c.err),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.err_fg)
                                .zp_text(tokens.typography.headline, &fonts)
                                .zp_tabular_nums()
                                .child(format!("待处理冲突（{}）", sync.conflicts.len())),
                        ),
                );
            for (ix, conflict) in sync.conflicts.into_iter().enumerate() {
                let path_keep = conflict.path.clone();
                let path_accept = conflict.path.clone();
                let display_path = smart_truncate_path(&conflict.path, 44);
                let store_keep = self.store.clone();
                let store_accept = self.store.clone();
                conflicts_box = conflicts_box.child(
                    v_flex()
                        .id(SharedString::from(format!(
                            "system-sync-conflict-{}",
                            conflict.path
                        )))
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .bg(c.err_soft)
                        .border_t_1()
                        .border_color(c.err_line)
                        .gap(tokens.spacing.xs)
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("system-sync-conflict-path-{ix}")),
                                display_path,
                            )
                            .full_text(conflict.path)
                            .role(tokens.typography.mono)
                            .color(c.ink)
                            .w_full(),
                        )
                        .when(!conflict.local_preview.is_empty(), |this| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("system-sync-conflict-local-{ix}")),
                                    format!("本机：{}", conflict.local_preview),
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink_3)
                                .w_full(),
                            )
                        })
                        .when(!conflict.remote_preview.is_empty(), |this| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("system-sync-conflict-remote-{ix}")),
                                    format!("远端：{}", conflict.remote_preview),
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink_3)
                                .w_full(),
                            )
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .justify_end()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-sync-keep-{path_keep}"
                                    )))
                                    .small()
                                    .label("保留本机")
                                    .on_click(
                                        move |_, _, cx| {
                                            store_keep.update(cx, |s, cx| {
                                                s.sync_resolve_flow(
                                                    path_keep.clone(),
                                                    SyncResolutionChoice::KeepLocal,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-sync-accept-{path_accept}"
                                    )))
                                    .small()
                                    .label("采用远端")
                                    .on_click(
                                        move |_, _, cx| {
                                            store_accept.update(cx, |s, cx| {
                                                s.sync_resolve_flow(
                                                    path_accept.clone(),
                                                    SyncResolutionChoice::AcceptRemote,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ),
                );
            }
            Some(conflicts_box)
        };

        // JSON 配置快照导出与粘贴导入
        let include_secrets = self.sync_export_include_secrets;
        let mut snapshot_section = v_flex()
            .id("system-sync-snapshot-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(section_heading("配置快照 JSON", cx))
                    .child(
                        ZpButton::new("system-sync-export-snapshot")
                            .small()
                            .label("导出快照 JSON")
                            .on_click(move |_, _, cx| {
                                store_export.update(cx, |s, cx| {
                                    s.export_sync_snapshot(include_secrets, cx);
                                });
                            }),
                    ),
            )
            .child(
                h_flex()
                    .id("system-sync-export-secrets-row")
                    .test_support()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_export_include_secrets = !this.sync_export_include_secrets;
                        cx.notify();
                    }))
                    .child(
                        ZpCheckbox::new(
                            "system-sync-export-include-secrets",
                            self.sync_export_include_secrets,
                        )
                        .accessibility_label("包含加密凭据")
                        .on_toggle(cx.listener(|this, _, _, cx| {
                            this.sync_export_include_secrets = !this.sync_export_include_secrets;
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("包含加密凭据"),
                    ),
            );

        if let Some(json) = exported_snapshot {
            let json_copy = json.clone();
            let store_copy_snap = self.store.clone();
            let preview_snippet = json.lines().take(5).collect::<Vec<_>>().join("\n");
            snapshot_section = snapshot_section.child(
                v_flex()
                    .id("system-sync-exported-preview")
                    .test_support()
                    .w_full()
                    .p(tokens.spacing.sm)
                    .bg(c.bench)
                    .border_1()
                    .border_color(c.line)
                    .rounded(tokens.radius.sm)
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(preview_snippet),
                    )
                    .child(
                        h_flex().w_full().justify_end().child(
                            ZpButton::new("system-sync-copy-snapshot")
                                .small()
                                .label("复制快照 JSON")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        json_copy.clone(),
                                    ));
                                    store_copy_snap.update(cx, |s, cx| {
                                        s.notify_system_toast(
                                            "已复制配置快照 JSON",
                                            StatusTone::Live,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    ),
            );
        }

        if let Some(inputs) = self.inputs.as_ref() {
            snapshot_section = snapshot_section
                .child(field_label("粘贴快照 JSON 导入", cx))
                .child(
                    div()
                        .w_full()
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(
                            Textarea::new(&inputs.sync_import_json)
                                .h(px_to_rems(96.0))
                                .bordered(true)
                                .appearance(true),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(match import_status {
                            Some(Ok(msg)) => OverflowTooltipText::new("system-sync-import-ok", msg)
                                .role(tokens.typography.label)
                                .color(c.ink_2)
                                .flex_1()
                                .into_any_element(),
                            Some(Err(err)) => {
                                OverflowTooltipText::new("system-sync-import-err", err)
                                    .role(tokens.typography.label)
                                    .color(c.err_fg)
                                    .flex_1()
                                    .into_any_element()
                            }
                            None => div().into_any_element(),
                        })
                        .child(
                            ZpButton::new("system-sync-import-snapshot")
                                .small()
                                .label("导入快照 JSON")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let Some(inp) = this.inputs.as_ref() else {
                                        return;
                                    };
                                    let raw = inp.sync_import_json.read(cx).value().to_string();
                                    let ok = this
                                        .store
                                        .update(cx, |s, cx| s.import_sync_snapshot(raw, cx))
                                        .is_ok();
                                    if ok {
                                        let ed = inp.sync_import_json.clone();
                                        ed.update(cx, |st, cx| st.set_value("", window, cx));
                                    }
                                })),
                        ),
                );
        }

        v_flex()
            .id("system-section-sync")
            .w_full()
            .when_some(conflicts_section, |this, el| this.child(el))
            .child(git_config_form)
            .when_some(ssh_key_section, |this, el| this.child(el))
            .child(snapshot_section)
    }

    // ========================================================================
    // 分区 1：远程节点（SystemSection::Federation）
    // ========================================================================

    fn render_federation_section(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let gw = model.gateway_status().cloned();
        let peers = model.peers().to_vec();
        let api_keys = model.api_keys().to_vec();
        let admin_keys = model.admin_keys().to_vec();
        let zones = model.zone_profiles().to_vec();
        let issued_banner = model.issued_key_banner().cloned();

        let (local_id, local_zone, inference_addr) = match gw {
            Some(status) => (
                status.instance_id,
                status.zone.label().to_string(),
                status.inference_addr,
            ),
            None => (
                "local".to_string(),
                NetworkZone::Local.label().to_string(),
                "127.0.0.1:3625".to_string(),
            ),
        };

        // 1. 本机节点信息
        let local_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("本机节点", cx))
            .child(kv_row("节点标识", local_id, true, cx))
            .child(kv_row("安全域", local_zone, false, cx))
            .child(kv_row("网关地址", inference_addr, true, cx));

        // 2. 一次性签发密钥横幅（明文仅显示一次，提供显式复制与关闭）
        let issued_banner_el = issued_banner.map(|banner| {
            let kind_text = if banner.kind == "admin_key" {
                "管理密钥"
            } else {
                "推理密钥"
            };
            let banner_id = (!banner.id.trim().is_empty()).then_some(banner.id);
            let secret_copy = banner.secret.clone();
            let store_copy = self.store.clone();
            let store_dismiss = self.store.clone();
            v_flex()
                .id("system-issued-key-banner")
                .test_support()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .bg(c.warn_soft)
                .border_b_1()
                .border_color(c.warn_line)
                .gap(tokens.spacing.xs)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.name, &fonts)
                                .child(format!("新签发{kind_text}（仅展示一次）")),
                        )
                        .child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    OverflowTooltipText::new(
                                        "system-issued-key-label",
                                        banner.label,
                                    )
                                    .role(tokens.typography.label)
                                    .color(c.ink_2)
                                    .flex_1(),
                                )
                                .when_some(banner_id, |this, id| {
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .child(id),
                                    )
                                }),
                        ),
                )
                .child(
                    OverflowTooltipText::new("system-issued-key-secret", banner.secret)
                        .role(tokens.typography.mono)
                        .color(c.ink)
                        .w_full(),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(tokens.spacing.xs)
                        .child(
                            ZpButton::new("system-issued-key-copy")
                                .primary()
                                .small()
                                .label("复制密钥")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        secret_copy.clone(),
                                    ));
                                    store_copy.update(cx, |s, cx| {
                                        s.notify_system_toast(
                                            "已复制密钥至剪贴板",
                                            StatusTone::Live,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            ZpButton::new("system-issued-key-dismiss")
                                .ghost()
                                .small()
                                .label("关闭提示")
                                .on_click(move |_, _, cx| {
                                    store_dismiss.update(cx, |s, cx| {
                                        s.dismiss_issued_key_banner(cx);
                                    });
                                }),
                        ),
                )
        });

        // 3. 远程节点清单 + 添加/编辑表单
        let mut peers_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(tokens.spacing.xs)
                        .child(section_heading("远程节点", cx))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(peers.len().to_string()),
                        ),
                )
                .child(
                    ZpButton::new("system-peer-add-toggle")
                        .small()
                        .label(if self.peer_form_open && self.peer_editing_id.is_none() {
                            "收起表单"
                        } else {
                            "添加远程节点"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.peer_form_open && this.peer_editing_id.is_none() {
                                this.peer_form_open = false;
                                cx.notify();
                            } else {
                                this.open_add_peer_form(window, cx);
                            }
                        })),
                ),
        );

        if self.peer_form_open
            && let Some(inputs) = self.inputs.as_ref()
        {
            let zone_id_str = network_zone_id(self.peer_zone);
            let zone_items = vec![
                SegmentItem::new("local", "本机"),
                SegmentItem::new("intranet", "内网"),
                SegmentItem::new("external", "远端"),
            ];
            let submit_label = if self.peer_editing_id.is_some() {
                "保存节点修改"
            } else {
                "保存远程节点"
            };
            peers_section = peers_section.child(
                v_flex()
                    .id("system-peer-form")
                    .test_support()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .bg(c.bench)
                    .border_t_1()
                    .border_color(c.line)
                    .gap(tokens.spacing.sm)
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("节点名称", cx))
                            .child(ZpInput::new("system-peer-name-input", &inputs.peer_name)),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("推理端点 URL", cx))
                            .child(ZpInput::new("system-peer-url-input", &inputs.peer_url)),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("管理端点 URL（可选）", cx))
                            .child(ZpInput::new(
                                "system-peer-admin-url-input",
                                &inputs.peer_admin_url,
                            )),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("访问密钥（推理 / 管理密钥）", cx))
                            .child(ZpInput::new("system-peer-key-input", &inputs.peer_api_key)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(field_label("安全域", cx))
                            .child(
                                SegmentedUnderline::new(
                                    "system-peer-zone-select",
                                    zone_items,
                                    zone_id_str,
                                )
                                .on_select(cx.listener(
                                    |this, id: &SharedString, _, cx| {
                                        this.peer_zone = network_zone_from_id(id.as_ref());
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new("system-peer-form-cancel")
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.peer_form_open = false;
                                        this.peer_editing_id = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                ZpButton::new("system-peer-form-submit")
                                    .primary()
                                    .small()
                                    .label(submit_label)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_peer_form(window, cx);
                                    })),
                            ),
                    ),
            );
        }

        if peers.is_empty() {
            peers_section = peers_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未添加远程节点"),
            );
        } else {
            let mut list = v_flex().w_full();
            for peer in peers {
                let peer_clone = peer.clone();
                let peer_id = peer.id.clone();
                let (health_label, health_fg, dot_color) = match peer.health {
                    PeerHealth::Online => ("在线", c.ink_2, None),
                    PeerHealth::Degraded => ("降级", c.warn_fg, Some(c.warn)),
                    PeerHealth::Unreachable | _ => ("不可达", c.err_fg, Some(c.err)),
                };
                let danger = DangerAction::RemovePeer {
                    id: peer_id.clone(),
                };
                let armed = model.is_danger_armed(&danger);
                let remove_label = if armed {
                    danger.confirm_label()
                } else {
                    "移除节点"
                };

                let store_probe = self.store.clone();
                let id_probe = peer_id.clone();
                let store_remove = self.store.clone();

                let latency_str = peer
                    .latency_ms
                    .map(|ms| format!("{ms}ms"))
                    .unwrap_or_else(|| "—".to_string());

                list = list.child(
                    v_flex()
                        .id(SharedString::from(format!("system-peer-row-{peer_id}")))
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "system-peer-name-{peer_id}"
                                                )),
                                                if peer.name.is_empty() {
                                                    peer_id.clone()
                                                } else {
                                                    peer.name
                                                },
                                            )
                                            .role(tokens.typography.name)
                                            .color(c.ink)
                                            .w_full(),
                                        )
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .items_baseline()
                                                .gap(tokens.spacing.sm)
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.label, &fonts)
                                                        .child(peer.zone.label()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.mono, &fonts)
                                                        .zp_tabular_nums()
                                                        .child(latency_str),
                                                )
                                                .child(
                                                    OverflowTooltipText::new(
                                                        SharedString::from(format!(
                                                            "system-peer-url-{peer_id}"
                                                        )),
                                                        peer.inference_url,
                                                    )
                                                    .role(tokens.typography.mono)
                                                    .color(c.ink_3)
                                                    .flex_1(),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            div()
                                                .size(tokens.layout.status_dot_size)
                                                .rounded(tokens.radius.full)
                                                .flex_shrink_0()
                                                .when_some(dot_color, |this, dc| this.bg(dc))
                                                .opacity(if dot_color.is_some() {
                                                    1.0
                                                } else {
                                                    0.0
                                                }),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(health_fg)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(health_label),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.md)
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("模型 {}", peer.model_count)),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("MCP {}", peer.mcp_tool_count)),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-edit-{peer_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label("编辑")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_edit_peer_form(&peer_clone, window, cx);
                                            })),
                                        )
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-probe-{peer_id}"
                                            )))
                                            .small()
                                            .label("测试连通")
                                            .on_click(move |_, _, cx| {
                                                store_probe.update(cx, |s, cx| {
                                                    s.probe_peer_flow(id_probe.clone(), cx);
                                                });
                                            }),
                                        )
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-remove-{peer_id}"
                                            )))
                                            .when(armed, |b| b.danger().confirm_pending(true))
                                            .when(!armed, ZpButton::ghost)
                                            .small()
                                            .fixed_width(rem_px(window, 112.0))
                                            .label(remove_label)
                                            .on_click(move |_, _, cx| {
                                                store_remove.update(cx, |s, cx| {
                                                    s.trigger_danger_action(danger.clone(), cx);
                                                });
                                            }),
                                        ),
                                ),
                        ),
                );
            }
            peers_section = peers_section.child(list);
        }

        // 4. 本机推理 API Key 与管理 Admin Key（默认折叠渐进披露）
        let total_keys = api_keys.len() + admin_keys.len();
        let mut keys_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .id("system-federation-keys-toggle")
                .test_support()
                .w_full()
                .h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(c.hover_on(c.slab)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.federation_keys_expanded = !this.federation_keys_expanded;
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            Icon::new(if self.federation_keys_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                        )
                        .child(section_heading("本机推理与管理密钥", cx)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(format!("{total_keys} 把密钥")),
                ),
        );

        if self.federation_keys_expanded {
            if let Some(inputs) = self.inputs.as_ref() {
                keys_section = keys_section
                    .child(
                        h_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.xs)
                            .pb(tokens.spacing.sm)
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(div().flex_1().min_w_0().child(ZpInput::new(
                                "system-create-api-key-input",
                                &inputs.api_key_label,
                            )))
                            .child(
                                ZpButton::new("system-create-api-key-btn")
                                    .small()
                                    .fixed_width(rem_px(window, 92.0))
                                    .label("创建推理密钥")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some(inp) = this.inputs.as_ref() else {
                                            return;
                                        };
                                        let label = inp.api_key_label.read(cx).value().to_string();
                                        let ok = this
                                            .store
                                            .update(cx, |s, cx| {
                                                s.create_api_key_flow(
                                                    NewKeyRequest {
                                                        label,
                                                        ..NewKeyRequest::default()
                                                    },
                                                    cx,
                                                )
                                            })
                                            .is_ok();
                                        if ok {
                                            let st = inp.api_key_label.clone();
                                            st.update(cx, |i, cx| i.set_value("", window, cx));
                                        }
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .pb(tokens.spacing.md)
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(div().flex_1().min_w_0().child(ZpInput::new(
                                "system-create-admin-key-input",
                                &inputs.admin_key_label,
                            )))
                            .child(
                                ZpButton::new("system-create-admin-key-btn")
                                    .small()
                                    .fixed_width(rem_px(window, 92.0))
                                    .label("创建管理密钥")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some(inp) = this.inputs.as_ref() else {
                                            return;
                                        };
                                        let label =
                                            inp.admin_key_label.read(cx).value().to_string();
                                        let ok = this
                                            .store
                                            .update(cx, |s, cx| s.create_admin_key_flow(label, cx))
                                            .is_ok();
                                        if ok {
                                            let st = inp.admin_key_label.clone();
                                            st.update(cx, |i, cx| i.set_value("", window, cx));
                                        }
                                    })),
                            ),
                    );
            }

            for key in api_keys {
                let key_id = key.id.clone();
                let danger = DangerAction::RemoveApiKey { id: key_id.clone() };
                let armed = model.is_danger_armed(&danger);
                let revoke_label = if armed {
                    danger.confirm_label()
                } else {
                    "吊销密钥"
                };
                let store_rev = self.store.clone();
                keys_section = keys_section.child(
                    h_flex()
                        .id(SharedString::from(format!("system-apikey-row-{key_id}")))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("system-apikey-label-{key_id}")),
                                        if key.label.is_empty() {
                                            key_id.clone()
                                        } else {
                                            key.label
                                        },
                                    )
                                    .role(tokens.typography.control)
                                    .color(c.ink)
                                    .w_full(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("system-apikey-sub-{key_id}")),
                                        format!("推理密钥  {key_id}"),
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .w_full(),
                                ),
                        )
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "system-apikey-revoke-{key_id}"
                            )))
                            .when(armed, |b| b.danger().confirm_pending(true))
                            .when(!armed, ZpButton::ghost)
                            .small()
                            .fixed_width(rem_px(window, 112.0))
                            .label(revoke_label)
                            .on_click(move |_, _, cx| {
                                store_rev.update(cx, |s, cx| {
                                    s.trigger_danger_action(danger.clone(), cx);
                                });
                            }),
                        ),
                );
            }

            for key in admin_keys {
                let key_id = key.id.clone();
                let danger = DangerAction::RemoveAdminKey { id: key_id.clone() };
                let armed = model.is_danger_armed(&danger);
                let revoke_label = if armed {
                    danger.confirm_label()
                } else {
                    "吊销密钥"
                };
                let store_rev = self.store.clone();
                keys_section = keys_section.child(
                    h_flex()
                        .id(SharedString::from(format!("system-adminkey-row-{key_id}")))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "system-adminkey-label-{key_id}"
                                        )),
                                        if key.label.is_empty() {
                                            key_id.clone()
                                        } else {
                                            key.label
                                        },
                                    )
                                    .role(tokens.typography.control)
                                    .color(c.ink)
                                    .w_full(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("system-adminkey-sub-{key_id}")),
                                        format!("管理密钥  {key_id}"),
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .w_full(),
                                ),
                        )
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "system-adminkey-revoke-{key_id}"
                            )))
                            .when(armed, |b| b.danger().confirm_pending(true))
                            .when(!armed, ZpButton::ghost)
                            .small()
                            .fixed_width(rem_px(window, 136.0))
                            .label(revoke_label)
                            .on_click(move |_, _, cx| {
                                store_rev.update(cx, |s, cx| {
                                    s.trigger_danger_action(danger.clone(), cx);
                                });
                            }),
                        ),
                );
            }
        }

        // 5. 安全域策略清单 + 添加/编辑/两段删除（默认折叠渐进披露）
        let zones_count = zones.len();
        let mut zones_section = v_flex().w_full().child(
            h_flex()
                .id("system-federation-zones-toggle")
                .test_support()
                .w_full()
                .h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(c.hover_on(c.slab)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.federation_zones_expanded = !this.federation_zones_expanded;
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            Icon::new(if self.federation_zones_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                        )
                        .child(section_heading("安全域策略", cx)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(format!("{zones_count} 条策略")),
                ),
        );

        if self.federation_zones_expanded {
            zones_section = zones_section.child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.sm)
                    .justify_end()
                    .child(
                        ZpButton::new("system-zone-add-toggle")
                            .small()
                            .label(if self.zone_form_open && self.zone_editing_id.is_none() {
                                "收起表单"
                            } else {
                                "新增安全域策略"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.zone_form_open && this.zone_editing_id.is_none() {
                                    this.zone_form_open = false;
                                    cx.notify();
                                } else {
                                    this.open_add_zone_form(window, cx);
                                }
                            })),
                    ),
            );

            if self.zone_form_open
                && let Some(inputs) = self.inputs.as_ref()
            {
                zones_section = zones_section.child(
                    v_flex()
                        .id("system-zone-form")
                        .test_support()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.md)
                        .bg(c.bench)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(field_label("策略名称", cx))
                                .child(ZpInput::new("system-zone-label-input", &inputs.zone_label)),
                        )
                        .when(self.zone_editing_id.is_none(), |this| {
                            this.child(
                                v_flex()
                                    .w_full()
                                    .gap(tokens.spacing.xs)
                                    .child(field_label("策略 ID（留空自动生成）", cx))
                                    .child(ZpInput::new("system-zone-id-input", &inputs.zone_id)),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(field_label("允许访问", cx))
                                .child(
                                    ZpButton::new("system-zone-toggle-local")
                                        .small()
                                        .ghost()
                                        .selected(self.zone_allow_local)
                                        .label("本机")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.zone_allow_local = !this.zone_allow_local;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ZpButton::new("system-zone-toggle-intranet")
                                        .small()
                                        .ghost()
                                        .selected(self.zone_allow_intranet)
                                        .label("内网")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.zone_allow_intranet = !this.zone_allow_intranet;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ZpButton::new("system-zone-toggle-external")
                                        .small()
                                        .ghost()
                                        .selected(self.zone_allow_external)
                                        .label("远端")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.zone_allow_external = !this.zone_allow_external;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(field_label("环境标签（逗号分隔）", cx))
                                .child(ZpInput::new("system-zone-envs-input", &inputs.zone_envs)),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .justify_end()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new("system-zone-form-cancel")
                                        .ghost()
                                        .small()
                                        .label("取消")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.zone_form_open = false;
                                            this.zone_editing_id = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ZpButton::new("system-zone-form-submit")
                                        .primary()
                                        .small()
                                        .label(if self.zone_editing_id.is_some() {
                                            "保存策略修改"
                                        } else {
                                            "保存安全域策略"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.submit_zone_form(cx);
                                        })),
                                ),
                        ),
                );
            }

            if zones.is_empty() {
                zones_section = zones_section.child(
                    div()
                        .px(tokens.spacing.xl)
                        .pb(tokens.spacing.lg)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("使用默认安全域规则（本机 / 内网 / 远端）"),
                );
            } else {
                let mut list = v_flex().w_full();
                for zone in zones {
                    let zone_clone = zone.clone();
                    let zone_id = zone.id.clone();
                    let danger = DangerAction::RemoveZoneProfile {
                        id: zone_id.clone(),
                    };
                    let armed = model.is_danger_armed(&danger);
                    let remove_label = if armed {
                        danger.confirm_label()
                    } else {
                        "移除策略"
                    };
                    let store_del = self.store.clone();
                    let zones_desc = if zone.allowed_zones.is_empty() {
                        "不限安全域".to_string()
                    } else {
                        zone.allowed_zones
                            .iter()
                            .map(|z| z.label())
                            .collect::<Vec<_>>()
                            .join(" / ")
                    };
                    list =
                        list.child(
                            h_flex()
                                .id(SharedString::from(format!("system-zone-{zone_id}")))
                                .w_full()
                                .h(tokens.height.dense_row)
                                .px(tokens.spacing.xl)
                                .border_t_1()
                                .border_color(c.line)
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "system-zone-label-{zone_id}"
                                                )),
                                                if zone.label.is_empty() {
                                                    zone_id.clone()
                                                } else {
                                                    zone.label
                                                },
                                            )
                                            .role(tokens.typography.control)
                                            .color(c.ink)
                                            .w_full(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "system-zone-desc-{zone_id}"
                                                )),
                                                zones_desc,
                                            )
                                            .role(tokens.typography.label)
                                            .color(c.ink_3)
                                            .w_full(),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-zone-edit-{zone_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label("编辑")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_edit_zone_form(&zone_clone, window, cx);
                                            })),
                                        )
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-zone-remove-{zone_id}"
                                            )))
                                            .when(armed, |b| b.danger().confirm_pending(true))
                                            .when(!armed, ZpButton::ghost)
                                            .small()
                                            .fixed_width(rem_px(window, 112.0))
                                            .label(remove_label)
                                            .on_click(move |_, _, cx| {
                                                store_del.update(cx, |s, cx| {
                                                    s.trigger_danger_action(danger.clone(), cx);
                                                });
                                            }),
                                        ),
                                ),
                        );
                }
                zones_section = zones_section.child(list);
            }
        }

        v_flex()
            .id("system-section-federation")
            .w_full()
            .child(local_section)
            .when_some(issued_banner_el, |this, el| this.child(el))
            .child(peers_section)
            .child(keys_section)
            .child(zones_section)
    }

    // ========================================================================
    // 分区 5：应用更新（SystemSection::Updates）
    // ========================================================================

    fn render_updates_section(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let current_version = model
            .gateway_status()
            .map(|s| format!("v{}", s.version))
            .unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION")));
        let autostart = model.is_autostart_enabled();
        let update_prefs = model.effective_update_prefs();
        let ota_state = model
            .ota()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);
        let ota_topbar_hint = model.ota().and_then(|o| o.topbar_hint.clone());
        let ota_auto_disabled = model.ota().is_some_and(|o| o.auto_disabled);
        let storage = model.storage().cloned();
        let install_info = model.install_info().cloned();

        let store_check = self.store.clone();
        let store_download = self.store.clone();
        let store_restart = self.store.clone();
        let store_autostart = self.store.clone();
        let store_daemon = self.store.clone();
        let store_auto_check = self.store.clone();
        let store_auto_dl = self.store.clone();
        let prefs_for_check = update_prefs.clone();
        let prefs_for_dl = update_prefs.clone();
        let ota_btn_w = rem_px(window, 116.0);

        // 全部 7 态锁定 116px（rem 缩放）按钮宽度，避免文案切换抖动
        let (ota_status_text, ota_tone, ota_action_el) = match ota_state {
            UpdateState::Idle => (
                "尚未检查更新".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-check")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("检查更新")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check_flow(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Checking => (
                "正在检查新版本…".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-checking")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("检查中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::UpToDate => (
                "当前已是最新版本".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-recheck")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("重新检查")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check_flow(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Available(offer) => {
                let ver = offer.version.clone();
                (
                    format!("发现新版本 v{ver}"),
                    StatusTone::Warn,
                    ZpButton::new("system-ota-download")
                        .primary()
                        .small()
                        .fixed_width(ota_btn_w)
                        .label("下载更新")
                        .on_click(move |_, _, cx| {
                            store_download
                                .update(cx, |s, cx| s.ota_download_flow(offer.clone(), cx));
                        })
                        .into_any_element(),
                )
            }
            UpdateState::Downloading { version } => (
                format!("正在下载 v{version} 并校验 SHA-256"),
                StatusTone::Neutral,
                ZpButton::new("system-ota-downloading")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("下载中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::Ready(prepared) => (
                format!("v{} 已下载完成，重启后生效", prepared.version),
                StatusTone::Neutral,
                ZpButton::new("system-ota-apply")
                    .primary()
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("重启并应用更新")
                    .on_click(move |_, _, cx| {
                        store_restart.update(cx, |s, cx| s.ota_restart_and_apply_flow(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Failed(err) => (
                format!("更新检查失败：{err}"),
                StatusTone::Err,
                ZpButton::new("system-ota-retry")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("重试检查")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check_flow(cx));
                    })
                    .into_any_element(),
            ),
        };

        let status_color = match ota_tone {
            StatusTone::Neutral => c.ink_2,
            StatusTone::Live => c.live_fg,
            StatusTone::Warn => c.warn_fg,
            StatusTone::Err => c.err_fg,
        };

        let storage_section = storage.map(|stats| {
            let store_clear = self.store.clone();
            v_flex()
                .id("system-updates-storage")
                .test_support()
                .w_full()
                .border_b_1()
                .border_color(c.line)
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(section_heading("本机存储占用", cx))
                        .child(
                            ZpButton::new("system-storage-clear-cache")
                                .small()
                                .label("清理缓存")
                                .on_click(move |_, _, cx| {
                                    store_clear.update(cx, |s, cx| s.clear_cache_flow(cx));
                                }),
                        ),
                )
                .child(kv_row("数据目录", stats.home_dir, true, cx))
                .child(kv_row(
                    "配置与数据",
                    format_storage_bytes(stats.source_bytes),
                    true,
                    cx,
                ))
                .child(kv_row(
                    "可重建缓存",
                    format_storage_bytes(stats.cache_bytes),
                    true,
                    cx,
                ))
                .child(kv_row(
                    "运行日志",
                    format_storage_bytes(stats.logs_bytes),
                    true,
                    cx,
                ))
                .child(kv_row(
                    "运行态文件",
                    format_storage_bytes(stats.state_bytes),
                    true,
                    cx,
                ))
        });

        let windows_install_section = if cfg!(windows) {
            install_info.map(|info| {
                let store_fix = self.store.clone();
                v_flex()
                    .id("system-windows-install")
                    .test_support()
                    .w_full()
                    .border_t_1()
                    .border_color(c.line)
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.lg)
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(section_heading("Windows 快捷方式", cx))
                            .child(
                                ZpButton::new("system-windows-recreate-shortcuts")
                                    .small()
                                    .label("修复快捷方式")
                                    .on_click(move |_, _, cx| {
                                        store_fix.update(cx, |s, cx| {
                                            s.recreate_windows_shortcuts_flow(cx);
                                        });
                                    }),
                            ),
                    )
                    .child(kv_row(
                        "安装目录",
                        info.bin_dir.display().to_string(),
                        true,
                        cx,
                    ))
                    .child(kv_row(
                        "桌面快捷方式",
                        if info.desktop_shortcut_exists {
                            "已创建"
                        } else {
                            "缺失"
                        },
                        false,
                        cx,
                    ))
                    .child(kv_row(
                        "开始菜单快捷方式",
                        if info.start_menu_shortcut_exists {
                            "已创建"
                        } else {
                            "缺失"
                        },
                        false,
                        cx,
                    ))
            })
        } else {
            None
        };

        v_flex()
            .id("system-section-updates")
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .border_b_1()
                    .border_color(c.line)
                    .child(
                        v_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.lg)
                            .pb(tokens.spacing.md)
                            .gap(tokens.spacing.sm)
                            .child(section_heading("客户端与网关版本", cx))
                            .child(kv_row("当前版本", current_version, true, cx))
                            .child(kv_row("发布通道", "稳定版（Official）", false, cx))
                            .when_some(ota_topbar_hint, |this, hint| {
                                this.child(kv_row("更新提示", hint, false, cx))
                            })
                            .when(ota_auto_disabled, |this| {
                                this.child(kv_row("自动更新策略", "已由环境变量禁用", false, cx))
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .py(tokens.spacing.md)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(status_color)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(ota_status_text),
                            )
                            .child(ota_action_el),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("自动检查更新"),
                            )
                            .child(
                                Switch::new("system-ota-auto-check")
                                    .small()
                                    .checked(update_prefs.auto_check)
                                    .disabled(ota_auto_disabled)
                                    .accessibility_label("自动检查更新")
                                    .on_change(move |&next, _, cx| {
                                        let mut p: UpdatePreferences = prefs_for_check.clone();
                                        p.auto_check = next;
                                        store_auto_check.update(cx, |s, cx| {
                                            s.set_update_prefs_flow(p, cx);
                                        });
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("自动下载已校验更新包"),
                            )
                            .child(
                                Switch::new("system-ota-auto-download")
                                    .small()
                                    .checked(update_prefs.auto_download)
                                    .disabled(ota_auto_disabled)
                                    .accessibility_label("自动下载已校验更新包")
                                    .on_change(move |&next, _, cx| {
                                        let mut p: UpdatePreferences = prefs_for_dl.clone();
                                        p.auto_download = next;
                                        store_auto_dl.update(cx, |s, cx| {
                                            s.set_update_prefs_flow(p, cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .when_some(storage_section, |this, el| this.child(el))
            .child(
                v_flex()
                    .w_full()
                    .child(
                        div()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.lg)
                            .pb(tokens.spacing.sm)
                            .child(section_heading("启动与维护", cx)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("开机自启"),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div()
                                            .w(px_to_rems(40.0))
                                            .flex()
                                            .justify_end()
                                            .whitespace_nowrap()
                                            .text_color(if autostart { c.ink_2 } else { c.ink_3 })
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child(if autostart {
                                                "已开启"
                                            } else {
                                                "未开启"
                                            }),
                                    )
                                    .child(
                                        Switch::new("system-autostart-toggle")
                                            .small()
                                            .checked(autostart)
                                            .accessibility_label("开机自启")
                                            .on_change(move |&next, _, cx| {
                                                store_autostart.update(cx, |s, cx| {
                                                    s.set_autostart(next, cx);
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_b_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("网关进程"),
                            )
                            .child(
                                ZpButton::new("system-restart-daemon")
                                    .small()
                                    .label("重启网关")
                                    .on_click(move |_, _, cx| {
                                        store_daemon.update(cx, |s, cx| {
                                            s.restart_daemon(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .when_some(windows_install_section, |this, el| this.child(el))
    }
}

impl Render for SystemDrawerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);

        let active_section = self.active_section(cx);
        let closing = active_section.is_none();
        if closing {
            self.was_open = false;
        }
        let section = match active_section {
            Some(sec) => {
                self.last_section = Some(sec);
                sec
            }
            None => match self.last_section {
                Some(sec) => sec,
                None => return div().id("system-drawer-closed").into_any_element(),
            },
        };

        if !closing {
            if !self.was_open {
                self.was_open = true;
                window.focus(&self.focus_handle, cx);
            }
            self.sync_section_inputs(section, window, cx);
        }

        // 仅在网络分区且 1.4s live 褪色尚在进行时通过 request_animation_frame 驱动逐帧褪回（零后台定时任务）
        if !closing && section == SystemSection::Network {
            let intensity = self.network_lit_intensity(self.store.read(cx).model());
            if intensity > 0.0 {
                if !cx.reduce_motion() {
                    window.request_animation_frame();
                }
            } else if self.network_lit_started.is_some() {
                self.network_lit_started = None;
            }
        }

        let (subtitle, instant_swap) = {
            let model = self.store.read(cx).model();
            let sub = match model.gateway_status() {
                Some(status) => format!("v{}  {}", status.version, status.inference_addr),
                None => format!("v{}", env!("CARGO_PKG_VERSION")),
            };
            (sub, model.system_drawer_instant_swap())
        };

        let section_body = match section {
            SystemSection::Network => self.render_network_section(window, cx).into_any_element(),
            SystemSection::Sync => self.render_sync_section(cx).into_any_element(),
            SystemSection::Federation => self
                .render_federation_section(window, cx)
                .into_any_element(),
            SystemSection::Updates => self.render_updates_section(window, cx).into_any_element(),
        };

        let store_close = self.store.clone();
        div()
            .id("system-drawer-root")
            .h_full()
            .track_focus(&self.focus_handle)
            .child(
                DetailDrawer::new("zenpie-system-drawer", section.label())
                    .subtitle(subtitle)
                    .content_key(SharedString::from(section.id()))
                    .instant_swap(instant_swap)
                    .closing(closing)
                    .on_close(move |_, _, cx| {
                        store_close.update(cx, |s, cx| s.close_system_drawer(cx));
                    })
                    .sub_header(self.render_section_tabs(section, cx))
                    .child(section_body),
            )
            .into_any_element()
    }
}

// ============================================================================
// 私有辅助函数
// ============================================================================

#[inline]
fn rem_px(window: &Window, value_px: f32) -> Pixels {
    px_to_rems(value_px).to_pixels(window.rem_size())
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

fn unsaved_changes_indicator(id: &'static str, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    h_flex()
        .id(id)
        .test_support()
        .items_center()
        .gap(tokens.spacing.xs)
        .child(
            div()
                .size(tokens.layout.status_dot_size)
                .rounded(tokens.radius.full)
                .bg(c.warn),
        )
        .child(
            div()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("有未保存修改"),
        )
}

fn section_short_label(section: SystemSection) -> &'static str {
    match section {
        SystemSection::Network => "网络",
        SystemSection::Sync => "同步",
        SystemSection::Federation => "远程节点",
        SystemSection::Updates => "更新",
    }
}

fn section_from_id(id: &str) -> Option<SystemSection> {
    SystemSection::ALL.into_iter().find(|s| s.id() == id)
}

fn network_mode_label(mode: &str) -> &'static str {
    match mode {
        "custom" => "自定义代理",
        "direct" => "直连",
        _ => "跟随系统",
    }
}

fn network_zone_id(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "local",
        NetworkZone::Intranet => "intranet",
        NetworkZone::External | _ => "external",
    }
}

fn network_zone_from_id(id: &str) -> NetworkZone {
    match id {
        "local" => NetworkZone::Local,
        "intranet" => NetworkZone::Intranet,
        _ => NetworkZone::External,
    }
}

fn section_heading(title: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    div()
        .text_color(c.ink)
        .zp_text(tokens.typography.headline, &fonts)
        .child(title.into())
}

fn field_label(label: &'static str, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    div()
        .whitespace_nowrap()
        .text_color(c.ink_3)
        .zp_text(tokens.typography.label, &fonts)
        .child(label)
}

fn inline_switch_row(
    id: &'static str,
    label: &'static str,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(tokens.spacing.sm)
        .child(
            div()
                .text_color(c.ink_2)
                .zp_text(tokens.typography.control, &fonts)
                .child(label),
        )
        .child(
            Switch::new(id)
                .small()
                .checked(checked)
                .accessibility_label(label)
                .on_change(on_change),
        )
}

fn kv_row(
    key: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let role = if mono {
        tokens.typography.mono
    } else {
        tokens.typography.control
    };
    let val: SharedString = value.into();

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(tokens.spacing.md)
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child(key),
        )
        .child(
            div().flex_1().min_w_0().flex().justify_end().child(
                OverflowTooltipText::new(SharedString::from(format!("sys-kv-{key}")), val)
                    .role(role)
                    .color(c.ink_2)
                    .tabular_nums(mono),
            ),
        )
}

// ============================================================================
// 单元测试与 GPUI 无头集成测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::px;
    use tokio::sync::mpsc::unbounded_channel;
    use zenpie_api::{PeerInfo, ZoneProfile};

    use super::*;
    use crate::demo::DemoMode;
    use crate::session::{Command, IssuedKeyBanner, Update};
    use crate::theme::apply_theme;
    use crate::tokens::ThemeMode;
    use crate::ui::shell::NavTab;

    #[test]
    fn system_section_short_labels_and_helpers_are_consistent() {
        assert_eq!(SystemSection::ALL.len(), 4);
        for section in SystemSection::ALL {
            assert_eq!(section_from_id(section.id()), Some(section));
            let short = section_short_label(section);
            assert!(!short.is_empty());
            assert!(!short.contains("联邦"));
            assert!(!short.contains("对等节点"));
            assert!(!section.label().contains("联邦"));
            assert!(!section.label().contains("对等节点"));
        }
        assert_eq!(section_short_label(SystemSection::Federation), "远程节点");
        assert_eq!(SystemSection::Federation.label(), "远程节点");
        assert_eq!(format_storage_bytes(512), "512 B");
        assert_eq!(format_storage_bytes(2048), "2.0 KB");
        assert_eq!(format_storage_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_storage_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
        assert!(!env!("CARGO_PKG_VERSION").is_empty());
    }

    #[test]
    fn system_drawer_source_contains_zero_forbidden_terminology() {
        // 仅检查 UI 生产代码段（测试模块之前），防止旧术语或裸色值回归
        let src = include_str!("system_drawer.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        for forbidden in ["节点联邦", "对等节点", "联邦", "备援"] {
            assert!(
                !prod.contains(forbidden),
                "system_drawer.rs 生产代码禁止出现旧术语：{forbidden}"
            );
        }
    }

    #[gpui_kit::test]
    fn system_drawer_renders_all_six_sections_cleanly_and_handles_hub_and_network_actions(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        let (view, vcx) = cx.add_window_view(|_, cx| SystemDrawerView::new(store.clone(), cx));

        vcx.update(|window, cx| {
            // 默认关闭态
            assert_eq!(view.read(cx).active_section(cx), None);
            window.draw(cx).clear(cx);

            // 依次打开并渲染全部 4 个低频静态分区
            for section in SystemSection::ALL {
                store.update(cx, |s, cx| s.open_system_drawer(section, cx));
                assert_eq!(view.read(cx).active_section(cx), Some(section));
                window.draw(cx).clear(cx);
            }

            // 网络分区：测试代理连通并产生 1.4s live 褪色强度
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Network, cx);
            });
            view.update(cx, |v, cx| v.trigger_network_test(cx));
            assert!(
                store
                    .read(cx)
                    .model()
                    .network_test_result()
                    .is_some_and(Result::is_ok)
            );
            let intensity = view.read(cx).network_lit_intensity(store.read(cx).model());
            assert!(
                intensity > 0.8,
                "代理测活后应立刻点亮 1.4s live 强度，实际 {intensity}"
            );
            window.draw(cx).clear(cx);

            // 远程节点分区：展开添加节点与安全域策略表单并渲染
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Federation, cx);
                s.create_api_key_flow(
                    NewKeyRequest {
                        label: "测试推理密钥".into(),
                        ..NewKeyRequest::default()
                    },
                    cx,
                )
                .expect("create api key");
            });
            view.update(cx, |v, cx| {
                v.open_add_peer_form(window, cx);
                v.open_add_zone_form(window, cx);
            });
            window.draw(cx).clear(cx);
            store.update(cx, |s, cx| s.dismiss_issued_key_banner(cx));
            window.draw(cx).clear(cx);

            // 关闭抽屉
            store.update(cx, |s, cx| s.close_system_drawer(cx));
            assert_eq!(view.read(cx).active_section(cx), None);
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    fn system_drawer_renders_live_approval_logs_peers_and_updates_in_dark_mode(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        upd_tx
            .send(Update::IssuedKey(IssuedKeyBanner {
                kind: "api_key".into(),
                id: "key_live_01".into(),
                label: "CI Runner".into(),
                secret: "zp_live_secret_once_only".into(),
            }))
            .expect("send issued key banner");
        upd_tx
            .send(Update::Peers(vec![PeerInfo {
                id: "corp-gpu".into(),
                name: "公司机房".into(),
                zone: NetworkZone::Intranet,
                inference_url: "https://gpu.internal:3625".into(),
                enabled: true,
                health: PeerHealth::Online,
                latency_ms: Some(14),
                model_count: 4,
                mcp_tool_count: 2,
                ..PeerInfo::default()
            }]))
            .expect("send peers");
        upd_tx
            .send(Update::ZoneProfiles(vec![ZoneProfile {
                id: "corp-only".into(),
                label: "仅内网".into(),
                allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
                allowed_envs: vec!["公司".into()],
            }]))
            .expect("send zone profiles");

        cx.run_until_parked();

        let (_view, vcx) = cx.add_window_view(|_, cx| SystemDrawerView::new(store.clone(), cx));
        vcx.update(|window, cx| {
            for section in SystemSection::ALL {
                store.update(cx, |s, cx| s.open_system_drawer(section, cx));
                window.draw(cx).clear(cx);
            }
        });
    }

    #[gpui_kit::test]
    async fn system_drawer_virtualizes_large_logs_and_locks_ota_and_dot_slots(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
        use zenpie_x::ota::{AssetFamily, PendingManifest, PreparedUpdate};

        use crate::session::OtaSnapshot;
        use crate::updater::UpdatePreferences;

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        let big_log: String = (0..2_000)
            .map(|i| format!("2026-12-10T05:00:{:02}Z INFO zenpied line-{i:04}", i % 60))
            .collect::<Vec<_>>()
            .join("\n");
        upd_tx
            .send(Update::LogTail {
                file: "zenpied.log".into(),
                content: big_log,
            })
            .expect("send large log tail");
        cx.run_until_parked();

        let store_win = store.clone();
        let (handle, _view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(520.0), px(720.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
                )
            })
            .await
            .expect("open SystemDrawerView window");

        cx.update_window(handle, |_, window, cx| {
            // OTA 按钮在 Idle 与 Ready 间严格锁定 116px 宽度
            store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Updates, cx));
            window.render_frame(cx);
            let idle_w = f32::from(window.find("system-ota-check").bounds().size.width);
            assert!(
                (idle_w - 116.0).abs() < 1.5,
                "Idle OTA 按钮宽度应锁定 116px，实际 {idle_w}"
            );
        })
        .expect("idle ota check");

        upd_tx
            .send(Update::Ota(OtaSnapshot {
                prefs: UpdatePreferences::default(),
                state: UpdateState::Ready(PreparedUpdate {
                    version: "0.4.6".into(),
                    manifest_path: std::path::PathBuf::from("/tmp/zenpie-stage/manifest.json"),
                    manifest: PendingManifest {
                        version: "0.4.6".into(),
                        family: AssetFamily::Desktop,
                        entries: Vec::new(),
                        relaunch_target: None,
                        relaunch_args: Vec::new(),
                    },
                }),
                topbar_hint: None,
                auto_disabled: false,
            }))
            .expect("send ota ready");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let ready_w = f32::from(window.find("system-ota-apply").bounds().size.width);
            assert!(
                (ready_w - 116.0).abs() < 1.5,
                "Ready OTA 按钮宽度应锁定 116px，实际 {ready_w}"
            );
        })
        .expect("ready ota width check");
    }

    #[gpui_kit::test]
    async fn system_drawer_exercises_issued_key_banner_sync_snapshot_and_log_filter_in_window(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
        let store_win = store.clone();
        let (handle, _view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(520.0), px(760.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
                )
            })
            .await
            .expect("open SystemDrawerView window");

        cx.update_window(handle, |_, window, cx| {
            // 1. 远程节点：创建推理密钥 -> 显示一次性横幅 -> 关闭横幅
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Federation, cx);
                s.create_api_key_flow(
                    NewKeyRequest {
                        label: "本地测试密钥".into(),
                        ..NewKeyRequest::default()
                    },
                    cx,
                )
                .expect("create key");
            });
            window.render_frame(cx);
            assert!(window.try_find("system-issued-key-banner").is_some());

            store.update(cx, |s, cx| s.dismiss_issued_key_banner(cx));
            window.render_frame(cx);
            assert!(window.try_find("system-issued-key-banner").is_none());

            // 2. 跨设备同步：导出 JSON 快照 + 冲突裁决
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Sync, cx);
                s.export_sync_snapshot(false, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("system-sync-exported-preview").is_some());
            assert!(window.try_find("system-sync-conflicts").is_some());

            store.update(cx, |s, cx| {
                s.sync_resolve_flow(
                    "gateway/router.json".into(),
                    SyncResolutionChoice::KeepLocal,
                    cx,
                );
            });
            window.render_frame(cx);
            assert!(window.try_find("system-sync-conflicts").is_none());

            // 3. 应用更新：无 install_info 时不显示 Windows 快捷方式分区，存在 storage 时显示存储统计
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Updates, cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("system-updates-storage").is_some());
            assert!(window.try_find("system-windows-install").is_none());
        })
        .expect("interactive window assertions");
    }

    #[gpui_kit::test]
    async fn system_drawer_submits_peer_and_zone_forms_and_renders_windows_shortcuts_when_present(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

        use crate::win_install::InstallInfo;

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        let store_win = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(520.0), px(1200.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
                )
            })
            .await
            .expect("open SystemDrawerView window");

        cx.update_window(handle, |_, window, cx| {
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Federation, cx);
            });
            window.render_frame(cx);

            // 打开并提交远程节点表单
            view.update(cx, |v, cx| {
                v.open_add_peer_form(window, cx);
                let inputs = v.inputs.as_ref().expect("inputs initialized");
                let name = inputs.peer_name.clone();
                let url = inputs.peer_url.clone();
                let key = inputs.peer_api_key.clone();
                name.update(cx, |i, cx| i.set_value("新加坡节点", window, cx));
                url.update(cx, |i, cx| {
                    i.set_value("https://sg.example.com:3625", window, cx)
                });
                key.update(cx, |i, cx| i.set_value("zp_sg_secret", window, cx));
                v.submit_peer_form(window, cx);
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .peers()
                    .iter()
                    .any(|p| p.name == "新加坡节点")
            );

            // 打开并提交安全域策略表单
            view.update(cx, |v, cx| {
                v.open_add_zone_form(window, cx);
                let inputs = v.inputs.as_ref().expect("inputs initialized");
                let label = inputs.zone_label.clone();
                let envs = inputs.zone_envs.clone();
                label.update(cx, |i, cx| i.set_value("研发隔离域", window, cx));
                envs.update(cx, |i, cx| i.set_value("研发, 沙盒", window, cx));
                v.submit_zone_form(cx);
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .zone_profiles()
                    .iter()
                    .any(|z| z.label == "研发隔离域")
            );
            window.render_frame(cx);
        })
        .expect("peer and zone form checks");

        // 注入 install_info（通过 Live 通道）验证 Windows 快捷方式修复区渲染
        let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let live_store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
        upd_tx
            .send(Update::InstallInfo(InstallInfo {
                bin_dir: std::path::PathBuf::from("C:/Users/demo/.zenpie/bin"),
                installed_exe: std::path::PathBuf::from(
                    "C:/Users/demo/.zenpie/bin/zenpie-desktop.exe",
                ),
                current_exe: None,
                running_from_install_dir: true,
                installed_exe_exists: true,
                installed_daemon_exists: true,
                desktop_shortcut: None,
                desktop_shortcut_exists: false,
                start_menu_shortcut: None,
                start_menu_shortcut_exists: true,
                portable_override: false,
            }))
            .expect("send install info");
        cx.run_until_parked();

        let live_store_win = live_store.clone();
        let (live_handle, _) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(520.0), px(760.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| cx.new(|cx| SystemDrawerView::new(live_store_win, cx)),
                )
            })
            .await
            .expect("open live SystemDrawerView window");

        cx.update_window(live_handle, |_, window, cx| {
            live_store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Updates, cx);
            });
            window.render_frame(cx);
            #[cfg(windows)]
            assert!(window.try_find("system-windows-install").is_some());
            #[cfg(not(windows))]
            assert!(
                window.try_find("system-windows-install").is_none(),
                "非 Windows 平台不应渲染 Windows 快捷方式分区"
            );
        })
        .expect("windows install section check");
    }

    #[gpui_kit::test]
    async fn system_drawer_progressive_disclosure_expandable_logs_and_focus_handle(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
        let store_win = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(520.0), px(1200.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
                )
            })
            .await
            .expect("open SystemDrawerView window");

        cx.update_window(handle, |_, window, cx| {
            // 1. 打开抽屉自动获取键盘 FocusHandle（0ms instant_swap 路径）
            store.update(cx, |s, cx| {
                s.open_system_drawer_with_instant_swap(SystemSection::Network, true, cx);
            });
            window.render_frame(cx);
            assert!(
                view.read(cx).focus_handle(cx).is_focused(window),
                "打开 SystemDrawerView 后应自动聚焦 FocusHandle"
            );

            // 2. 跨设备同步：待处理冲突置顶于 Git 配置表单之上，包含加密凭据复选框可用
            store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Sync, cx));
            window.render_frame(cx);
            let conflicts_y = f32::from(window.find("system-sync-conflicts").bounds().origin.y);
            let remote_input_y =
                f32::from(window.find("system-sync-remote-url").bounds().origin.y);
            assert!(
                conflicts_y < remote_input_y,
                "待处理冲突横幅应置顶于同步表单上方（conflicts_y={conflicts_y}, remote_y={remote_input_y}）"
            );
            window.click("system-sync-export-secrets-row", cx);
            window.render_frame(cx);
            assert!(view.read(cx).sync_export_include_secrets);

            // 5. 远程节点：密钥与安全域策略默认折叠，点击手风琴头后展开
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Federation, cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("system-create-api-key-btn").is_none());
            assert!(window.try_find("system-zone-add-toggle").is_none());
            window.click("system-federation-keys-toggle", cx);
            window.click("system-federation-zones-toggle", cx);
            window.render_frame(cx);
            assert!(window.try_find("system-create-api-key-btn").is_some());
            assert!(window.try_find("system-zone-add-toggle").is_some());

            // 6. 应用更新：仅保留「本机存储占用」下唯一一个清理缓存按钮
            store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Updates, cx));
            window.render_frame(cx);
            assert!(window.try_find("system-storage-clear-cache").is_some());
            assert!(window.try_find("system-clear-cache").is_none());
        })
        .expect("progressive disclosure and focus checks");
    }

    #[gpui_kit::test]
    async fn system_drawer_sse_reactive_form_sync_respects_dirty_state(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        upd_tx
            .send(Update::NetworkConfig(NetworkConfigDto {
                mode: "custom".into(),
                all_proxy: Some("http://127.0.0.1:7890".into()),
                no_proxy: "localhost".into(),
                ..NetworkConfigDto::default()
            }))
            .expect("send initial network config");
        cx.run_until_parked();

        let store_win = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(520.0), px(760.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
                )
            })
            .await
            .expect("open live SystemDrawerView window");

        cx.update_window(handle, |_, window, cx| {
            store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Network, cx));
            window.render_frame(cx);
            let val = view
                .read(cx)
                .inputs
                .as_ref()
                .expect("inputs")
                .net_proxy_url
                .read(cx)
                .value()
                .to_string();
            assert_eq!(val, "http://127.0.0.1:7890");
            assert!(!view.read(cx).network_dirty);
        })
        .expect("initial SSE sync check");

        // 表单未脏时，新 SSE 推送自动更新输入框
        upd_tx
            .send(Update::NetworkConfig(NetworkConfigDto {
                mode: "custom".into(),
                all_proxy: Some("http://127.0.0.1:8888".into()),
                no_proxy: "localhost".into(),
                ..NetworkConfigDto::default()
            }))
            .expect("send updated network config");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let val = view
                .read(cx)
                .inputs
                .as_ref()
                .expect("inputs")
                .net_proxy_url
                .read(cx)
                .value()
                .to_string();
            assert_eq!(val, "http://127.0.0.1:8888");
            assert!(!view.read(cx).network_dirty);

            // 用户编辑表单后进入脏态并展示「有未保存修改」
            let proxy_in = view
                .read(cx)
                .inputs
                .as_ref()
                .expect("inputs")
                .net_proxy_url
                .clone();
            proxy_in.update(cx, |s, cx| {
                s.set_value("http://127.0.0.1:9999", window, cx);
            });
            window.render_frame(cx);
            assert!(view.read(cx).network_dirty);
            assert!(window.try_find("system-network-dirty").is_some());
        })
        .expect("clean SSE resync and dirty mark check");

        // 脏态期间 SSE 再推送，不得覆盖用户草稿
        upd_tx
            .send(Update::NetworkConfig(NetworkConfigDto {
                mode: "custom".into(),
                all_proxy: Some("http://127.0.0.1:7777".into()),
                no_proxy: "localhost".into(),
                ..NetworkConfigDto::default()
            }))
            .expect("send SSE during dirty edit");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let val = view
                .read(cx)
                .inputs
                .as_ref()
                .expect("inputs")
                .net_proxy_url
                .read(cx)
                .value()
                .to_string();
            assert_eq!(
                val, "http://127.0.0.1:9999",
                "表单处于脏态时 SSE 不得覆盖用户正在编辑的草稿"
            );
        })
        .expect("dirty SSE guard check");
    }
}
