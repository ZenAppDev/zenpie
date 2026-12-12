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

mod federation;
mod federation_security;
mod helpers;
mod network;
mod sync;
mod updates;

use std::fmt;
use std::time::Instant;

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
};
use zenpie_api::NetworkZone;

use self::helpers::{section_from_id, section_short_label};
use crate::theme::zp_tokens;
use crate::ui::components::{DetailDrawer, SegmentItem, SegmentedUnderline, StatusTone};
use crate::ui::state::{DesktopModel, DesktopStore, SystemSection};

/// 抽屉内全部可编辑输入框与多行编辑器的延迟初始化集合（在首帧 `render` 中按需创建，不改动 `new` 签名）。
struct SystemDrawerInputs {
    // 1. 远程节点表单与一键配对条
    peer_pairing_uri: Entity<InputState>,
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
    /// 最近一次保存网络设置失败的原因，写在“当前生效”行；再次编辑或保存成功后清除。
    network_save_error: Option<String>,
    suppress_network_dirty: bool,

    // 跨设备同步草稿与 SSE 响应式同步状态
    sync_synced_key: Option<(String, String, String, bool, bool, bool, bool)>,
    sync_enabled_draft: Option<bool>,
    sync_prefs_draft: Option<bool>,
    sync_agents_md_draft: Option<bool>,
    sync_secrets_draft: Option<bool>,
    sync_dirty: bool,
    /// 最近一次保存同步设置失败的原因，写在“状态”行；再次编辑或保存成功后清除。
    sync_save_error: Option<String>,
    suppress_sync_dirty: bool,
    sync_export_include_secrets: bool,
    /// 同步分区的「高级」（Git 信息、SSH 公钥、配置快照）是否展开，默认收起。
    sync_advanced_open: bool,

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
            network_save_error: None,
            suppress_network_dirty: false,
            sync_synced_key: None,
            sync_enabled_draft: None,
            sync_prefs_draft: None,
            sync_agents_md_draft: None,
            sync_secrets_draft: None,
            sync_dirty: false,
            sync_save_error: None,
            suppress_sync_dirty: false,
            sync_export_include_secrets: false,
            sync_advanced_open: false,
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
        let peer_pairing_uri =
            cx.new(|cx| InputState::new(window, cx).placeholder("粘贴配对码 zenpie://connect?…"));
        let peer_name = cx.new(|cx| InputState::new(window, cx).placeholder("例如：香港 GPU"));
        let peer_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://node.example.com:3625"));
        let peer_admin_url = cx
            .new(|cx| InputState::new(window, cx).placeholder("可选管理地址（https://node:3626）"));
        let peer_api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("对端推理密钥（留空则编辑时保持原密钥）")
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
            InputState::new(window, cx).placeholder("http://127.0.0.1:7897 或 socks5://…")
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
                match ev {
                    InputEvent::Change if !this.suppress_network_dirty => {
                        this.network_save_error = None;
                        this.refresh_network_dirty(cx);
                        cx.notify();
                    }
                    // 设置行的输入框回车或失焦时生效（DESIGN.md Setting Row）。
                    InputEvent::PressEnter { .. } | InputEvent::Blur if this.network_dirty => {
                        this.commit_network(cx);
                    }
                    _ => {}
                }
            },
        );
        let net_no_proxy_sub = cx.subscribe_in(
            &net_no_proxy,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                match ev {
                    InputEvent::Change if !this.suppress_network_dirty => {
                        this.network_save_error = None;
                        this.refresh_network_dirty(cx);
                        cx.notify();
                    }
                    // 设置行的输入框回车或失焦时生效（DESIGN.md Setting Row）。
                    InputEvent::PressEnter { .. } | InputEvent::Blur if this.network_dirty => {
                        this.commit_network(cx);
                    }
                    _ => {}
                }
            },
        );
        let sync_remote_sub = cx.subscribe_in(
            &sync_remote_url,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                match ev {
                    InputEvent::Change if !this.suppress_sync_dirty => {
                        this.sync_save_error = None;
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }
                    // 设置行的输入框回车或失焦时生效（DESIGN.md Setting Row）。
                    InputEvent::PressEnter { .. } | InputEvent::Blur if this.sync_dirty => {
                        this.commit_sync_config(cx);
                    }
                    _ => {}
                }
            },
        );
        let sync_branch_sub = cx.subscribe_in(
            &sync_branch,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                match ev {
                    InputEvent::Change if !this.suppress_sync_dirty => {
                        this.sync_save_error = None;
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }
                    // 设置行的输入框回车或失焦时生效（DESIGN.md Setting Row）。
                    InputEvent::PressEnter { .. } | InputEvent::Blur if this.sync_dirty => {
                        this.commit_sync_config(cx);
                    }
                    _ => {}
                }
            },
        );
        let sync_device_sub = cx.subscribe_in(
            &sync_device_name,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                match ev {
                    InputEvent::Change if !this.suppress_sync_dirty => {
                        this.sync_save_error = None;
                        this.refresh_sync_dirty(cx);
                        cx.notify();
                    }
                    // 设置行的输入框回车或失焦时生效（DESIGN.md Setting Row）。
                    InputEvent::PressEnter { .. } | InputEvent::Blur if this.sync_dirty => {
                        this.commit_sync_config(cx);
                    }
                    _ => {}
                }
            },
        );
        self._subscriptions.push(net_proxy_sub);
        self._subscriptions.push(net_no_proxy_sub);
        self._subscriptions.push(sync_remote_sub);
        self._subscriptions.push(sync_branch_sub);
        self._subscriptions.push(sync_device_sub);

        self.inputs = Some(SystemDrawerInputs {
            peer_pairing_uri,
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

        let instant_swap = self.store.read(cx).model().system_drawer_instant_swap();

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
                    .content_key(SharedString::from(section.id()))
                    .instant_swap(instant_swap)
                    .instant_open(instant_swap)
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

#[cfg(test)]
mod tests;
