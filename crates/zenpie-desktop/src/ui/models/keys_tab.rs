//! Right workspace Tab 1 (`密钥与接入`) on `模型供应商`:
//! - Plan/region pills at top
//! - Inline API key management (`+ 添加密钥` expands inline `surface_container_low` row)
//! - 1-click connectivity test (`测试连接`) & `轮询 / 顺次优先` strategy toggle
//! - `>= 3` keys reveals `批量选择` toolbar (batch test / recover / 2-step delete)
//! - Collapsible secondary/quota secret pools below
//! - OAuth / Device-Code login button opening `Presence`-animated `460px` `login_sheet.rs`

use std::collections::BTreeSet;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::InputState;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPoolKeyRequest, KeyPoolSpec, PoolKeyStatus, PoolStatus, ProviderModelFetchStatus,
    UpdatePoolKeyRequest,
};

use super::catalog::{
    ProviderBrandGroup, auth_supports_api_key, login_methods, pool_health_status,
};
use super::login_sheet::LoginTargetSpec;
use super::pool_card::PoolCardSpec;
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, scroll_column, section_heading, subtle_pill, text, tonal_section, weight,
};
use crate::ui::key_sheet::{
    format_extra_pool_subtitle, format_protocols_line, secret_placeholder_for_prefixes,
    send_hub_request, sheet_error_box, sheet_ok_box,
};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InlineKeyForm {
    Add { pool: String },
    Edit { pool: String, key: PoolKeyStatus },
}

#[derive(Clone, PartialEq)]
pub(super) struct KeysTabSnapshot {
    pub(super) group_key: String,
    pub(super) plugin_id: String,
    pub(super) active_provider_id: String,
    pub(super) variants: Vec<(String, String, Option<String>, Status, usize)>,
    pub(super) active_name: String,
    pub(super) active_protocols: Vec<String>,
    pub(super) active_auth: Vec<String>,
    pub(super) default_base_url: Option<String>,
    pub(super) primary_pool: Option<PoolStatus>,
    pub(super) extra_specs: Vec<KeyPoolSpec>,
    pub(super) extra_pools: Vec<PoolStatus>,
    pub(super) refreshing: bool,
    pub(super) model_status: Option<ProviderModelFetchStatus>,
    pub(super) model_count: usize,
    pub(super) model_error: Option<String>,
    pub(super) hide_accounts: bool,
}

/// Strong window-scoped view for Tab 1 (`密钥与接入`).
pub(super) struct ProviderKeysTabView {
    pub(super) shell: WeakEntity<ShellView>,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) palette: Palette,
    pub(super) snap: KeysTabSnapshot,
    pub(super) active_form: Option<InlineKeyForm>,
    pub(super) pending_form_focus: bool,
    pub(super) show_advanced: bool,
    pub(super) label_input: Option<Entity<InputState>>,
    pub(super) secret_input: Option<Entity<InputState>>,
    pub(super) weight_input: Option<Entity<InputState>>,
    pub(super) priority_input: Option<Entity<InputState>>,
    pub(super) batch_mode: bool,
    pub(super) batch_selected: BTreeSet<u64>,
    pub(super) batch_confirm_delete: bool,
    pub(super) extra_pools_expanded: bool,
    pub(super) probe_requested: bool,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    pub(super) notice: Option<String>,
    _task: Option<Task<()>>,
}

impl ProviderKeysTabView {
    pub(super) fn new(
        shell: WeakEntity<ShellView>,
        tx: UnboundedSender<Command>,
        palette: Palette,
        snap: KeysTabSnapshot,
    ) -> Self {
        let extra_has_keys = snap.extra_pools.iter().any(|p| !p.keys.is_empty());
        Self {
            shell,
            tx,
            palette,
            snap,
            active_form: None,
            pending_form_focus: false,
            show_advanced: false,
            label_input: None,
            secret_input: None,
            weight_input: None,
            priority_input: None,
            batch_mode: false,
            batch_selected: BTreeSet::new(),
            batch_confirm_delete: false,
            extra_pools_expanded: extra_has_keys,
            probe_requested: false,
            busy: false,
            error: None,
            notice: None,
            _task: None,
        }
    }

    pub(super) fn sync(
        &mut self,
        tx: UnboundedSender<Command>,
        palette: Palette,
        next: KeysTabSnapshot,
    ) -> bool {
        self.tx = tx;
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        let plan_switched = self.snap.group_key != next.group_key
            || self.snap.active_provider_id != next.active_provider_id;
        if plan_switched {
            self.active_form = None;
            self.batch_mode = false;
            self.batch_selected.clear();
            self.batch_confirm_delete = false;
            self.probe_requested = false;
            self.error = None;
            self.notice = None;
            self.extra_pools_expanded = next.extra_pools.iter().any(|p| !p.keys.is_empty());
            changed = true;
        }
        if self.probe_requested && !next.refreshing {
            self.probe_requested = false;
            match next.model_status {
                Some(ProviderModelFetchStatus::Error) => {
                    self.error = Some(
                        next.model_error
                            .clone()
                            .unwrap_or_else(|| "连接测试未通过，请检查密钥是否有效".into()),
                    );
                    self.notice = None;
                }
                _ => {
                    self.notice = Some(if next.model_count > 0 {
                        format!("连接正常（可用模型 {} 个）", next.model_count)
                    } else {
                        "连接请求已返回正常".into()
                    });
                    self.error = None;
                }
            }
            changed = true;
        }
        if self.snap != next {
            self.snap = next;
            changed = true;
        }
        changed
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.label_input.is_none() {
            self.label_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("备注名称（如 主力密钥 / 团队账号）")
                    .default_value("default")
            }));
            self.secret_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("粘贴 API 密钥（本地加密保存）")
            }));
            self.weight_input = Some(cx.new(|cx| InputState::new(window, cx).default_value("1")));
            self.priority_input = Some(cx.new(|cx| InputState::new(window, cx).default_value("0")));
        }
        if self.pending_form_focus
            && let Some(sec) = &self.secret_input
        {
            self.pending_form_focus = false;
            sec.focus_handle(cx).focus(window, cx);
        }
    }

    pub(super) fn open_add_form(
        &mut self,
        pool: String,
        prefixes: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_inputs(window, cx);
        self.error = None;
        self.notice = None;
        self.show_advanced = false;
        let placeholder = secret_placeholder_for_prefixes(&prefixes, false);
        self.secret_input = Some(cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        }));
        if let Some(l) = &self.label_input {
            l.update(cx, |s, cx| s.set_value("default", window, cx));
        }
        if let Some(w) = &self.weight_input {
            w.update(cx, |s, cx| s.set_value("1", window, cx));
        }
        if let Some(p) = &self.priority_input {
            p.update(cx, |s, cx| s.set_value("0", window, cx));
        }
        self.active_form = Some(InlineKeyForm::Add { pool });
        self.pending_form_focus = true;
        cx.notify();
    }

    pub(super) fn open_edit_form(
        &mut self,
        pool: String,
        key: PoolKeyStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_inputs(window, cx);
        self.error = None;
        self.notice = None;
        self.show_advanced = key.weight != 1 || key.priority != 0;
        let placeholder = secret_placeholder_for_prefixes(&[], true);
        self.secret_input = Some(cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        }));
        if let Some(l) = &self.label_input {
            l.update(cx, |s, cx| s.set_value(key.label.clone(), window, cx));
        }
        if let Some(w) = &self.weight_input {
            w.update(cx, |s, cx| s.set_value(key.weight.to_string(), window, cx));
        }
        if let Some(p) = &self.priority_input {
            p.update(cx, |s, cx| {
                s.set_value(key.priority.to_string(), window, cx)
            });
        }
        self.active_form = Some(InlineKeyForm::Edit { pool, key });
        self.pending_form_focus = true;
        cx.notify();
    }

    pub(super) fn submit_inline_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.active_form.clone() else {
            return;
        };
        let label = self
            .label_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let secret = self
            .secret_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let weight = self
            .weight_input
            .as_ref()
            .and_then(|i| i.read(cx).value().trim().parse::<u32>().ok())
            .unwrap_or(1)
            .max(1);
        let priority = self
            .priority_input
            .as_ref()
            .and_then(|i| i.read(cx).value().trim().parse::<u32>().ok())
            .unwrap_or(0);

        let request = match form {
            InlineKeyForm::Add { pool } => {
                if secret.is_empty() {
                    self.error = Some("请粘贴 API 密钥".into());
                    cx.notify();
                    return;
                }
                Request::AddPoolKey {
                    plugin: self.snap.plugin_id.clone(),
                    pool,
                    req: AddPoolKeyRequest {
                        label: if label.is_empty() {
                            "default".into()
                        } else {
                            label
                        },
                        secret,
                        weight,
                        priority,
                    },
                }
            }
            InlineKeyForm::Edit { pool, key } => Request::UpdatePoolKey {
                plugin: self.snap.plugin_id.clone(),
                pool,
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if label.is_empty() { key.label } else { label }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(weight),
                    priority: Some(priority),
                },
            },
        };

        self.busy = true;
        self.error = None;
        self.notice = None;
        self._task = Some(send_hub_request(
            self.tx.clone(),
            request,
            window,
            cx,
            |view, res, _, _| {
                view.busy = false;
                match res {
                    Ok(Response::Added(msg)) => {
                        view.active_form = None;
                        view.notice = Some(msg);
                    }
                    Ok(_) => {
                        view.active_form = None;
                        view.notice = Some("已保存密钥".into());
                    }
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    pub(super) fn trigger_connectivity_test(&mut self, cx: &mut Context<Self>) {
        self.probe_requested = true;
        self.error = None;
        self.notice = Some("正在测试接口连通性…".into());
        let _ = self.tx.send(Command::RefreshProviderModels {
            plugin_id: Some(self.snap.plugin_id.clone()),
            provider_id: Some(self.snap.active_provider_id.clone()),
            sync_routes: true,
        });
        cx.notify();
    }
}

impl Render for ProviderKeysTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);

        let mut col = scroll_column("provider-keys-tab-scroll")
            .px(px(24.))
            .py(px(18.))
            .gap(px(16.));

        // 1. Plan / Region selector pills when brand has multiple variants
        if self.snap.variants.len() > 1 {
            let mut pills = div()
                .debug_selector(|| "provider-plan-pills".to_string())
                .flex()
                .flex_wrap()
                .gap(px(8.));
            let group_key = self.snap.group_key.clone();
            for (v_idx, (prov_id, plan_title, region, st, kcount)) in
                self.snap.variants.iter().enumerate()
            {
                let active = prov_id == &self.snap.active_provider_id;
                let pid_click = prov_id.clone();
                let gkey_click = group_key.clone();
                let shell_weak = self.shell.clone();
                let label = match region {
                    Some(reg) => format!("{plan_title} · {reg}"),
                    None => plan_title.clone(),
                };
                pills = pills.child(
                    div()
                        .id(SharedString::from(format!("keys-plan-pill-{v_idx}")))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container)
                        })
                        .border_1()
                        .border_color(c(if active { p.border_strong } else { p.hairline }))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(dot(&p, *st))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                },
                                label,
                            )
                            .font_weight(weight(if active {
                                600
                            } else {
                                500
                            })),
                        )
                        .when(*kcount > 0, |d| {
                            d.child(subtle_pill(&p, format!("{kcount} 密钥")))
                        })
                        .on_click(move |_, _, cx| {
                            if let Some(shell) = shell_weak.upgrade() {
                                shell.update(cx, |this, cx| {
                                    this.models_ui
                                        .borrow_mut()
                                        .selected_plan_by_group
                                        .insert(gkey_click.clone(), pid_click.clone());
                                    cx.notify();
                                });
                            }
                        }),
                );
            }
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        text(type_scale::CAPTION, p.text_secondary, "选择套餐或站点区域")
                            .font_weight(weight(600)),
                    )
                    .child(pills),
            );
        }

        // 2. OAuth / Device-Code login banner when supported
        let oauth_methods = login_methods(&self.snap.active_auth);
        let supports_key = auth_supports_api_key(&self.snap.active_auth);
        if !oauth_methods.is_empty() {
            let spec = LoginTargetSpec {
                plugin_id: self.snap.plugin_id.clone(),
                provider_id: self.snap.active_provider_id.clone(),
                provider_name: self.snap.active_name.clone(),
                methods: oauth_methods,
            };
            let shell_weak = self.shell.clone();
            col = col.child(
                tonal_section(&p).p(px(14.)).child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    text(type_scale::BODY, p.text_primary, "账号授权登录")
                                        .font_weight(weight(600)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    p.text_secondary,
                                    if supports_key {
                                        "支持通过浏览器或设备码登录复用订阅额度，也可直接使用下方 API 密钥。"
                                    } else {
                                        "通过浏览器或设备码授权登录，令牌将自动刷新并在本地加密保存。"
                                    },
                                )),
                        )
                        .child(
                            Button::new("keys-tab-open-oauth")
                                .label("账号登录")
                                .primary()
                                .compact()
                                .on_click(move |_, _, cx| {
                                    if let Some(shell) = shell_weak.upgrade() {
                                        shell.update(cx, |this, cx| {
                                            this.open_provider_login_modal(spec.clone(), cx);
                                        });
                                    }
                                }),
                        ),
                ),
            );
        }

        if let Some(err) = &self.error {
            col = col.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.notice {
            col = col.child(sheet_ok_box(ok, cx));
        }

        // 3. Primary inline API keys card
        let mut desc_parts = vec![format!(
            "接口格式：{}",
            format_protocols_line(&self.snap.active_protocols)
        )];
        if let Some(url) = self
            .snap
            .default_base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            desc_parts.push(url.to_string());
        }
        let primary_desc = desc_parts.join(" · ");
        col = col.child(self.render_pool_card(
            PoolCardSpec {
                palette: &p,
                section_idx: 0,
                pool_name: &self.snap.active_provider_id,
                title: "API 密钥".to_string(),
                subtitle_tag: None,
                description: Some(&primary_desc),
                prefixes: &[],
                console_url: None,
                pool_status: self.snap.primary_pool.as_ref(),
                can_add_key: supports_key,
                is_primary: true,
            },
            cx,
        ));

        // 4. Collapsible secondary / quota secret pools
        if !self.snap.extra_specs.is_empty() {
            let configured_extras = self
                .snap
                .extra_specs
                .iter()
                .filter(|spec| {
                    self.snap
                        .extra_pools
                        .iter()
                        .any(|kp| kp.pool == spec.pool && !kp.keys.is_empty())
                })
                .count();
            let disclosure_header = div()
                .id("keys-extra-pools-toggle")
                .px(px(14.))
                .py(px(11.))
                .rounded(px(size::CARD_RADIUS))
                .bg(c(p.surface_container))
                .cursor_pointer()
                .hover(move |d| d.bg(hover_bg))
                .flex()
                .items_center()
                .justify_between()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.extra_pools_expanded = !this.extra_pools_expanded;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Icon::new(if self.extra_pools_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(14.))
                            .text_color(c(p.text_secondary)),
                        )
                        .child(section_heading(
                            &p,
                            IconName::Settings2,
                            format!(
                                "附加密钥与额度查询（已配置 {configured_extras} / {}）",
                                self.snap.extra_specs.len()
                            ),
                            None,
                        )),
                )
                .child(text(
                    type_scale::SUB,
                    p.accent_text,
                    if self.extra_pools_expanded {
                        "收起"
                    } else {
                        "展开设置"
                    },
                ));

            let mut extra_wrap = div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(disclosure_header);
            if self.extra_pools_expanded {
                for (idx, spec) in self.snap.extra_specs.iter().enumerate() {
                    let pool_st = self.snap.extra_pools.iter().find(|kp| kp.pool == spec.pool);
                    let sub_tag = format_extra_pool_subtitle(spec);
                    extra_wrap = extra_wrap.child(
                        div()
                            .pl(px(12.))
                            .border_l_2()
                            .border_color(c(p.hairline))
                            .child(self.render_pool_card(
                                PoolCardSpec {
                                    palette: &p,
                                    section_idx: idx + 1,
                                    pool_name: &spec.pool,
                                    title: spec.label.clone(),
                                    subtitle_tag: sub_tag,
                                    description: spec.description.as_deref(),
                                    prefixes: &spec.prefixes,
                                    console_url: spec.console_url.as_deref(),
                                    pool_status: pool_st,
                                    can_add_key: true,
                                    is_primary: false,
                                },
                                cx,
                            )),
                    );
                }
            }
            col = col.child(extra_wrap);
        }

        col
    }
}

pub(super) fn build_keys_tab_snapshot(
    shell: &ShellView,
    live: &LiveMatrix,
    group: &ProviderBrandGroup,
    active_provider_id: &str,
) -> KeysTabSnapshot {
    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == active_provider_id)
        .or_else(|| group.variants.first());

    let variants: Vec<(String, String, Option<String>, Status, usize)> = group
        .variants
        .iter()
        .map(|v| {
            let keys: &[PoolKeyStatus] = live
                .keypools
                .iter()
                .find(|kp| kp.plugin == v.cap.plugin_id && kp.pool == v.cap.provider_id)
                .map_or(&[], |kp| kp.keys.as_slice());
            let (st, _) = pool_health_status(keys);
            (
                v.cap.provider_id.clone(),
                v.plan_title.clone(),
                v.region_badge.clone(),
                st,
                keys.len(),
            )
        })
        .collect();

    let (active_pid, active_name, active_protocols, active_auth, default_base_url) =
        if let Some(v) = active_var {
            (
                v.cap.provider_id.clone(),
                if v.cap.name.trim().is_empty() {
                    v.cap.provider_id.clone()
                } else {
                    v.cap.name.clone()
                },
                v.cap.protocols.clone(),
                v.cap.auth.clone(),
                v.cap.default_base_url.clone(),
            )
        } else {
            (
                active_provider_id.to_string(),
                group.title.clone(),
                Vec::new(),
                vec!["api_key".into()],
                None,
            )
        };

    let primary_pool = live
        .keypools
        .iter()
        .find(|kp| kp.plugin == group.plugin_id && kp.pool == active_pid)
        .cloned();
    let extra_pools: Vec<PoolStatus> = live
        .keypools
        .iter()
        .filter(|kp| {
            kp.plugin == group.plugin_id
                && group.extra_pools.iter().any(|spec| spec.pool == kp.pool)
        })
        .cloned()
        .collect();
    let models_entry = live
        .provider_models
        .providers
        .iter()
        .find(|e| e.plugin_id == group.plugin_id && e.provider_id == active_pid);

    KeysTabSnapshot {
        group_key: group.key.clone(),
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_pid,
        variants,
        active_name,
        active_protocols,
        active_auth,
        default_base_url,
        primary_pool,
        extra_specs: group.extra_pools.clone(),
        extra_pools,
        refreshing: live.provider_models_refreshing,
        model_status: models_entry.map(|e| e.status),
        model_count: models_entry.map_or(0, |e| e.models.len()),
        model_error: models_entry.and_then(|e| e.error.clone()),
        hide_accounts: shell.hide_accounts(),
    }
}
