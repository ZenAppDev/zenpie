//! 原生配置与凭据抽屉集合（基于 `gpui_kit` `window.open_sheet` + `Input::mask_toggle()`）：
//! - KeyPool 新增 / 原地修改（轮换凭据 + 自动重置健康态） / 自定义池
//! - 模型供应商 OAuth / 设备码登录（打开验证页、复制设备码、自动轮询 `finish`）
//! - 远程 MCP 服务连接与多鉴权头编辑（支持 `Authorization: Bearer` 与 `CONTEXT7_API_KEY` 等自定义头）
//! - 联网搜索源新增/编辑（`AnySearch` / `Tavily` / `Exa` / `Brave` / `SearXNG`）
//! - `provider-std` 自定义上游实例（自动授予域名白名单）
//! - `router-core` 模型路由与逻辑别名编辑器

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputState};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_api::{
    AddPoolKeyRequest, McpAuthHeaderInput, McpServerInfo, PoolKeyStatus, ProviderFinishRequest,
    UpdateMcpServerRequest, UpdatePoolKeyRequest,
};

use super::*;
use crate::hub::{
    Request, Response, RouterCandidateDraft, RouterRouteDraft, SearchSourceDraft,
    apply_router_settings, default_search_base_url, router_aliases_from_settings,
    router_routes_from_settings,
};
use crate::session::Command;

fn send_hub_request<V: 'static>(
    tx: UnboundedSender<Command>,
    request: Request,
    window: &Window,
    cx: &mut Context<V>,
    on_done: impl FnOnce(&mut V, Result<Response, String>, &mut Window, &mut Context<V>) + 'static,
) -> Task<()> {
    cx.spawn_in(window, async move |this, cx| {
        let (reply, mut updates) = unbounded_channel();
        if tx
            .send(Command::Hub {
                request: Box::new(request),
                reply,
            })
            .is_ok()
        {
            while let Some((done, result)) = updates.recv().await {
                if done {
                    let _ = this.update_in(cx, |view, window, cx| {
                        on_done(view, result, window, cx);
                        cx.notify();
                    });
                    return;
                }
            }
        }
        let _ = this.update_in(cx, |view, window, cx| {
            on_done(view, Err("本机网关连接已关闭".into()), window, cx);
            cx.notify();
        });
    })
}

fn field_label(label: impl Into<SharedString>, hint: Option<&str>, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(div().text_sm().font_medium().child(label.into()))
        .when_some(hint, |d, h| {
            d.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(h.to_string()),
            )
        })
}

fn sheet_error_box(err: &str, cx: &App) -> Div {
    div()
        .p_2()
        .rounded_md()
        .bg(cx.theme().danger.opacity(0.12))
        .border_1()
        .border_color(cx.theme().danger.opacity(0.35))
        .text_sm()
        .text_color(cx.theme().danger)
        .child(err.to_string())
}

fn sheet_ok_box(msg: &str, cx: &App) -> Div {
    div()
        .p_2()
        .rounded_md()
        .bg(cx.theme().success.opacity(0.12))
        .border_1()
        .border_color(cx.theme().success.opacity(0.35))
        .text_sm()
        .text_color(cx.theme().success)
        .child(msg.to_string())
}

// =========================================================================
// 1. KeyPool 新增 / 原地修改（轮换） / 自定义池抽屉
// =========================================================================

/// 从已安装活跃供应商插件与模型凭据池自动汇总的可选目标池。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeyPoolOption {
    pub(super) plugin_id: String,
    pub(super) pool: String,
    pub(super) label: String,
    pub(super) key_count: usize,
    pub(super) is_quota_pool: bool,
}

fn default_keypool_option_index(options: &[KeyPoolOption]) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
    options
        .iter()
        .position(|opt| !opt.is_quota_pool && opt.key_count == 0)
        .or(Some(0))
}

enum KeySheetMode {
    Add {
        plugin: String,
        pool: String,
    },
    Edit {
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    },
    CustomPool,
}

struct KeyPoolSheetView {
    tx: UnboundedSender<Command>,
    mode: KeySheetMode,
    pool_options: Vec<KeyPoolOption>,
    selected_option: Option<usize>,
    manual_target: bool,
    plugin_input: Option<Entity<InputState>>,
    pool_input: Option<Entity<InputState>>,
    label_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    weight_input: Entity<InputState>,
    priority_input: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    done: Option<String>,
    _task: Option<Task<()>>,
}

/// 打开「添加 Key」抽屉（用于任意供应商、MCP 服务或搜索源 KeyPool）。
pub(super) fn open_add_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin: String,
    pool: String,
    title: impl Into<String>,
) {
    let title = title.into();
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：主力 Key / 团队账号")
            .default_value("default")
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("粘贴 API Key 或访问令牌（落盘即 AES-GCM 加密）")
    });
    let weight_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
    let priority_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
    let focus_target = secret_input.clone();

    let view = cx.new(|_| KeyPoolSheetView {
        tx,
        mode: KeySheetMode::Add { plugin, pool },
        pool_options: Vec::new(),
        selected_option: None,
        manual_target: false,
        plugin_input: None,
        pool_input: None,
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(480.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

/// 打开「修改 / 轮换 Key」抽屉：新密钥留空时仅更新备注/权重/优先级，填写新密钥时重新加密并重置健康状态。
pub(super) fn open_edit_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin: String,
    pool: String,
    key: PoolKeyStatus,
) {
    let title = format!("修改凭据 · {plugin} / {pool}");
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("备注名称")
            .default_value(key.label.clone())
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("留空则保留当前密钥；输入新密钥立即轮换并恢复健康")
    });
    let weight_input =
        cx.new(|cx| InputState::new(window, cx).default_value(key.weight.to_string()));
    let priority_input =
        cx.new(|cx| InputState::new(window, cx).default_value(key.priority.to_string()));
    let focus_target = secret_input.clone();

    let view = cx.new(|_| KeyPoolSheetView {
        tx,
        mode: KeySheetMode::Edit { plugin, pool, key },
        pool_options: Vec::new(),
        selected_option: None,
        manual_target: false,
        plugin_input: None,
        pool_input: None,
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(480.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

/// 打开「添加供应商凭据 Key」抽屉：自动根据已安装活跃供应商插件列出可点击选项，仅在需要时切换为手动输入。
pub(super) fn open_custom_pool_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    options: Vec<KeyPoolOption>,
) {
    let selected_option = default_keypool_option_index(&options);
    let manual_target = options.is_empty();
    let (default_plugin, default_pool) = selected_option
        .and_then(|idx| options.get(idx))
        .map(|opt| (opt.plugin_id.clone(), opt.pool.clone()))
        .unwrap_or_default();

    let plugin_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：provider-glm / provider-zenmux / provider-std")
            .default_value(default_plugin)
    });
    let pool_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：glm / zenmux / openai / minimax-cn")
            .default_value(default_pool)
    });
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：主力 Key / 团队账号")
            .default_value("default")
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("粘贴 API Key 或访问令牌（落盘即 AES-GCM 加密）")
    });
    let weight_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
    let priority_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
    let focus_target = if manual_target {
        plugin_input.clone()
    } else {
        secret_input.clone()
    };

    let view = cx.new(|_| KeyPoolSheetView {
        tx,
        mode: KeySheetMode::CustomPool,
        pool_options: options,
        selected_option,
        manual_target,
        plugin_input: Some(plugin_input),
        pool_input: Some(pool_input),
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title("添加供应商凭据 Key")
            .child(view.clone())
    });
}

impl KeyPoolSheetView {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label_input.read(cx).value().trim().to_string();
        let secret = self.secret_input.read(cx).value().trim().to_string();
        let weight = self
            .weight_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(1)
            .max(1);
        let priority = self
            .priority_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(0);

        let request = match &self.mode {
            KeySheetMode::Add { plugin, pool } => {
                if secret.is_empty() {
                    self.error = Some("请填写 API Key / 访问令牌".into());
                    cx.notify();
                    return;
                }
                Request::AddPoolKey {
                    plugin: plugin.clone(),
                    pool: pool.clone(),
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
            KeySheetMode::Edit { plugin, pool, key } => Request::UpdatePoolKey {
                plugin: plugin.clone(),
                pool: pool.clone(),
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if label.is_empty() {
                        key.label.clone()
                    } else {
                        label
                    }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(weight),
                    priority: Some(priority),
                },
            },
            KeySheetMode::CustomPool => {
                let (plugin, pool) = if !self.manual_target
                    && let Some(opt) = self
                        .selected_option
                        .and_then(|idx| self.pool_options.get(idx))
                {
                    (opt.plugin_id.clone(), opt.pool.clone())
                } else {
                    (
                        self.plugin_input
                            .as_ref()
                            .map(|e| e.read(cx).value().trim().to_string())
                            .unwrap_or_default(),
                        self.pool_input
                            .as_ref()
                            .map(|e| e.read(cx).value().trim().to_string())
                            .unwrap_or_default(),
                    )
                };
                if plugin.is_empty() || pool.is_empty() {
                    self.error =
                        Some("请选择目标供应商插件，或填写所属插件 ID 与 KeyPool 名称".into());
                    cx.notify();
                    return;
                }
                if secret.is_empty() {
                    self.error = Some("请填写 API Key / 访问令牌".into());
                    cx.notify();
                    return;
                }
                Request::AddPoolKey {
                    plugin,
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
        };

        self.busy = true;
        self.error = None;
        self._task = Some(send_hub_request(
            self.tx.clone(),
            request,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::Added(msg)) => {
                        view.done = Some(msg);
                        window.close_sheet(cx);
                    }
                    Ok(_) => {
                        window.close_sheet(cx);
                    }
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for KeyPoolSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();

        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.done {
            body = body.child(sheet_ok_box(ok, cx));
        }

        match &self.mode {
            KeySheetMode::Add { plugin, pool } => {
                body = body.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(cx.theme().muted)
                        .text_sm()
                        .child(format!("目标凭据池：{plugin} / {pool}")),
                );
            }
            KeySheetMode::Edit { plugin, pool, key } => {
                body = body.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(cx.theme().muted)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .child(format!("凭据 #{0} · {plugin} / {pool}", key.id)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("当前掩码：{} · 状态：{}", key.masked, key.health)),
                        ),
                );
            }
            KeySheetMode::CustomPool => {
                if !self.pool_options.is_empty() {
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .child("选择供应商 / 凭据池（来自已安装插件）"),
                            )
                            .child(
                                Button::new("kp-toggle-manual-target")
                                    .label(if self.manual_target {
                                        "返回插件选择"
                                    } else {
                                        "自定义输入"
                                    })
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.manual_target = !this.manual_target;
                                        cx.notify();
                                    })),
                            ),
                    );
                    let mut chips = div().flex().flex_wrap().gap_2();
                    for (idx, opt) in self.pool_options.iter().enumerate() {
                        let is_sel = !self.manual_target && self.selected_option == Some(idx);
                        let pl = opt.plugin_id.clone();
                        let po = opt.pool.clone();
                        let chip_label = if opt.is_quota_pool {
                            format!("{}（配额）", opt.label)
                        } else if opt.key_count > 0 {
                            format!("{} · 已配 {}", opt.label, opt.key_count)
                        } else {
                            opt.label.clone()
                        };
                        chips = chips.child(
                            Button::new(SharedString::from(format!("kp-opt-{idx}")))
                                .label(chip_label)
                                .when(is_sel, |b| b.primary())
                                .when(!is_sel, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.selected_option = Some(idx);
                                    this.manual_target = false;
                                    if let Some(p_in) = &this.plugin_input {
                                        p_in.update(cx, |s, cx| {
                                            s.set_value(pl.clone(), window, cx);
                                        });
                                    }
                                    if let Some(pool_in) = &this.pool_input {
                                        pool_in.update(cx, |s, cx| {
                                            s.set_value(po.clone(), window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    body = body.child(chips);
                    if !self.manual_target
                        && let Some(opt) = self
                            .selected_option
                            .and_then(|idx| self.pool_options.get(idx))
                    {
                        body = body.child(
                            div()
                                .p_2()
                                .rounded_md()
                                .bg(cx.theme().muted)
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("目标凭据池：{} / {}", opt.plugin_id, opt.pool)),
                        );
                    }
                }
                if (self.manual_target || self.pool_options.is_empty())
                    && let (Some(p_in), Some(pool_in)) = (&self.plugin_input, &self.pool_input)
                {
                    body = body
                        .child(field_label(
                            "所属插件 ID",
                            Some("如 provider-glm / provider-zenmux / provider-std"),
                            cx,
                        ))
                        .child(Input::new(p_in))
                        .child(field_label(
                            "KeyPool 名称",
                            Some("如 glm / zenmux / openai"),
                            cx,
                        ))
                        .child(Input::new(pool_in));
                }
            }
        }

        let secret_label = match &self.mode {
            KeySheetMode::Edit { .. } => "新密钥（留空保留原密钥）",
            _ => "API Key / 访问令牌",
        };
        body = body
            .child(field_label("备注名称", Some("便于区分多把 Key"), cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                secret_label,
                Some("AES-GCM 加密落盘，点击右侧眼睛切换可见"),
                cx,
            ))
            .child(Input::new(&self.secret_input).mask_toggle())
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("权重", Some(">= 1"), cx))
                            .child(Input::new(&self.weight_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("优先级", Some("数字越小越优先"), cx))
                            .child(Input::new(&self.priority_input)),
                    ),
            )
            .child(
                div()
                    .pt_2()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("key-sheet-cancel")
                            .label("取消")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("key-sheet-submit")
                            .label(match &self.mode {
                                KeySheetMode::Edit { .. } => "保存修改",
                                _ => "加密保存",
                            })
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            );
        body
    }
}

// =========================================================================
// 2. 模型供应商 OAuth / Device-Code 账号登录抽屉
// =========================================================================

struct AuthChallenge {
    auth_id: String,
    verification_uri: Option<String>,
    user_code: Option<String>,
    instructions: Option<String>,
    interval_secs: u64,
}

struct ProviderLoginSheetView {
    tx: UnboundedSender<Command>,
    plugin_id: String,
    provider_id: String,
    provider_name: String,
    methods: Vec<String>,
    selected_method: usize,
    label_input: Entity<InputState>,
    manual_input: Entity<InputState>,
    challenge: Option<AuthChallenge>,
    polling: bool,
    busy: bool,
    status_text: Option<String>,
    error: Option<String>,
    done: Option<String>,
    _task: Option<Task<()>>,
    _poll_task: Option<Task<()>>,
}

/// 打开供应商账号登录抽屉（支持 GitHub Copilot 设备码、GLM OAuth、OpenDesign 设备码等所有插件登录协议）。
pub(super) fn open_provider_login_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin_id: String,
    provider_id: String,
    provider_name: String,
    methods: Vec<String>,
) {
    let title = format!("账号登录 · {provider_name}");
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("备注（如：个人账号 / 团队订阅）")
            .default_value("subscription")
    });
    let manual_input = cx.new(|cx| {
        InputState::new(window, cx).placeholder("若供应商需要回填授权码/回调参数，请粘贴到此处")
    });
    let view = cx.new(|cx| {
        let mut this = ProviderLoginSheetView {
            tx,
            plugin_id,
            provider_id,
            provider_name,
            methods: if methods.is_empty() {
                vec!["oauth".into()]
            } else {
                methods
            },
            selected_method: 0,
            label_input,
            manual_input,
            challenge: None,
            polling: false,
            busy: false,
            status_text: None,
            error: None,
            done: None,
            _task: None,
            _poll_task: None,
        };
        if this.methods.len() == 1 {
            this.start_authorize(window, cx);
        }
        this
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

fn login_method_label(method: &str) -> String {
    match method {
        "device_code" => "设备码登录 (Device Code)".into(),
        "oauth" => "浏览器 OAuth 登录".into(),
        "bigmodel" => "智谱 BigModel 账号登录".into(),
        "zai_cn" => "Z.ai 国内版账号登录".into(),
        "team" => "团队版登录".into(),
        other => other.to_string(),
    }
}

impl ProviderLoginSheetView {
    fn current_method(&self) -> String {
        self.methods
            .get(self.selected_method)
            .cloned()
            .unwrap_or_default()
    }

    fn start_authorize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let method = self.current_method();
        self.busy = true;
        self.polling = false;
        self._poll_task = None;
        self.error = None;
        self.status_text = Some("正在向供应商申请登录会话…".into());
        let req = Request::ProviderAuthorize {
            plugin: self.plugin_id.clone(),
            provider: self.provider_id.clone(),
            method,
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::ProviderAuthorized(val)) => {
                        let auth_id = val
                            .get("auth_id")
                            .or_else(|| val.get("device_code"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        if auth_id.is_empty() {
                            view.error = Some(format!("供应商未返回 auth_id：{val}"));
                            return;
                        }
                        let verification_uri = val
                            .get("verification_uri_complete")
                            .or_else(|| val.get("verification_uri"))
                            .or_else(|| val.get("url"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let user_code = val
                            .get("user_code")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let instructions = val
                            .get("instructions")
                            .or_else(|| val.get("message"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let interval_secs = val
                            .get("interval")
                            .and_then(Value::as_u64)
                            .unwrap_or(5)
                            .clamp(2, 15);
                        view.challenge = Some(AuthChallenge {
                            auth_id,
                            verification_uri,
                            user_code,
                            instructions,
                            interval_secs,
                        });
                        view.status_text =
                            Some("请在浏览器完成授权，抽屉将自动检测登录完成状态…".into());
                        view.start_auto_poll(window, cx);
                    }
                    Ok(_) => view.error = Some("供应商登录响应异常".into()),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    fn start_auto_poll(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(ch) = &self.challenge else { return };
        let auth_id = ch.auth_id.clone();
        let interval = ch.interval_secs;
        let plugin = self.plugin_id.clone();
        let provider = self.provider_id.clone();
        let tx = self.tx.clone();
        self.polling = true;

        self._poll_task = Some(cx.spawn_in(window, async move |this, cx| {
            for attempt in 1..=60u32 {
                cx.background_executor()
                    .timer(Duration::from_secs(interval))
                    .await;
                let params = this.read_with(cx, |view, cx| {
                    if !view.polling || view.done.is_some() {
                        return None;
                    }
                    Some((
                        view.label_input.read(cx).value().trim().to_string(),
                        view.manual_input.read(cx).value().trim().to_string(),
                    ))
                });
                let Ok(Some((label, input))) = params else {
                    return;
                };
                let (reply, mut updates) = unbounded_channel();
                if tx
                    .send(Command::Hub {
                        request: Box::new(Request::ProviderFinish {
                            plugin: plugin.clone(),
                            provider: provider.clone(),
                            req: ProviderFinishRequest {
                                auth_id: auth_id.clone(),
                                input,
                                label,
                            },
                        }),
                        reply,
                    })
                    .is_err()
                {
                    return;
                }
                let mut outcome = None;
                while let Some((done, res)) = updates.recv().await {
                    if done {
                        outcome = Some(res);
                        break;
                    }
                }
                let Some(res) = outcome else { return };
                match res {
                    Ok(Response::Added(msg)) => {
                        let _ = this.update_in(cx, |view, window, cx| {
                            view.polling = false;
                            view.done = Some(msg);
                            view.error = None;
                            view.status_text = Some("登录成功，凭据已加密写入 KeyPool！".into());
                            window.close_sheet(cx);
                            cx.notify();
                        });
                        return;
                    }
                    Ok(_) => return,
                    Err(e) => {
                        let lower = e.to_ascii_lowercase();
                        let still_pending = lower.contains("pending")
                            || lower.contains("refused")
                            || lower.contains("slow_down")
                            || e.contains("等待")
                            || e.contains("尚未完成")
                            || e.contains("授权未完成");
                        let _ = this.update_in(cx, |view, _, cx| {
                            if still_pending {
                                view.status_text = Some(format!(
                                    "等待浏览器确认授权…（已轮询 {attempt} 次，每 {interval}s 自动检测）"
                                ));
                            } else {
                                view.polling = false;
                                view.error = Some(e);
                            }
                            cx.notify();
                        });
                        if !still_pending {
                            return;
                        }
                    }
                }
            }
            let _ = this.update_in(cx, |view, _, cx| {
                view.polling = false;
                view.status_text = Some("自动轮询超时，完成浏览器授权后可点击「立即验证登录」".into());
                cx.notify();
            });
        }));
    }

    fn finish_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ch) = &self.challenge else { return };
        let label = self.label_input.read(cx).value().trim().to_string();
        let input = self.manual_input.read(cx).value().trim().to_string();
        self.busy = true;
        self.error = None;
        let req = Request::ProviderFinish {
            plugin: self.plugin_id.clone(),
            provider: self.provider_id.clone(),
            req: ProviderFinishRequest {
                auth_id: ch.auth_id.clone(),
                input,
                label,
            },
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::Added(msg)) => {
                        view.polling = false;
                        view.done = Some(msg);
                        window.close_sheet(cx);
                    }
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for ProviderLoginSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();

        body = body.child(
            div()
                .p_2()
                .rounded_md()
                .bg(cx.theme().muted)
                .text_sm()
                .child(format!(
                    "供应商：{}（{} / {}）",
                    self.provider_name, self.plugin_id, self.provider_id
                )),
        );

        if self.methods.len() > 1 {
            let mut pills = div().flex().flex_wrap().gap_2();
            for (i, m) in self.methods.iter().enumerate() {
                pills = pills.child(
                    Button::new(SharedString::from(format!("login-method-{i}")))
                        .label(login_method_label(m))
                        .when(i == self.selected_method, |b| b.primary())
                        .when(i != self.selected_method, |b| b.outline())
                        .compact()
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.selected_method = i;
                            this.challenge = None;
                            this.start_authorize(window, cx);
                        })),
                );
            }
            body = body
                .child(field_label("选择登录方式", None, cx))
                .child(pills);
        }

        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.done {
            body = body.child(sheet_ok_box(ok, cx));
        }
        if let Some(st) = &self.status_text {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(st.clone()),
            );
        }

        if let Some(ch) = &self.challenge {
            if let Some(code) = &ch.user_code {
                let code_copy = code.clone();
                body = body.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(cx.theme().muted)
                        .border_1()
                        .border_color(cx.theme().border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("一次性设备验证码"),
                                )
                                .child(
                                    div()
                                        .text_lg()
                                        .font_semibold()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .child(code.clone()),
                                ),
                        )
                        .child(
                            Button::new("login-copy-code")
                                .label("复制验证码")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        code_copy.clone(),
                                    ));
                                    this.status_text = Some("已复制验证码到剪贴板".into());
                                    cx.notify();
                                })),
                        ),
                );
            }
            if let Some(uri) = &ch.verification_uri {
                let uri_open = uri.clone();
                let uri_copy = uri.clone();
                body = body.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("授权验证地址"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(uri.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("login-open-browser")
                                        .label("在浏览器中打开登录页")
                                        .primary()
                                        .compact()
                                        .on_click(move |_, _, cx| {
                                            cx.open_url(&uri_open);
                                        }),
                                )
                                .child(
                                    Button::new("login-copy-url")
                                        .label("复制链接")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                uri_copy.clone(),
                                            ));
                                            this.status_text = Some("已复制授权链接".into());
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            if let Some(inst) = &ch.instructions {
                body = body.child(div().text_sm().child(inst.clone()));
            }
            body = body
                .child(field_label("凭据备注", Some("保存在 KeyPool 中的标签"), cx))
                .child(Input::new(&self.label_input))
                .child(field_label(
                    "可选回填码 / 回调参数",
                    Some("仅当供应商要求手工粘贴码时填写"),
                    cx,
                ))
                .child(Input::new(&self.manual_input));
        }

        let mut footer = div().pt_2().flex().justify_end().gap_2().child(
            Button::new("login-cancel")
                .label("关闭")
                .ghost()
                .on_click(|_, window, cx| window.close_sheet(cx)),
        );
        if self.challenge.is_none() {
            footer = footer.child(
                Button::new("login-start")
                    .label("开始登录")
                    .primary()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_authorize(window, cx);
                    })),
            );
        } else {
            footer = footer
                .child(
                    Button::new("login-restart")
                        .label("重新获取验证码")
                        .outline()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_authorize(window, cx);
                        })),
                )
                .child(
                    Button::new("login-finish-now")
                        .label("立即验证登录")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.finish_now(window, cx);
                        })),
                );
        }
        body.child(footer)
    }
}

// =========================================================================
// 3. 远程 MCP 服务连接与多鉴权头编辑抽屉
// =========================================================================

struct HeaderRowDraft {
    name_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    bearer: bool,
    existing_pool: Option<String>,
    existing_mask: Option<String>,
}

struct McpServerEditSheetView {
    tx: UnboundedSender<Command>,
    server: McpServerInfo,
    label_input: Entity<InputState>,
    url_input: Entity<InputState>,
    headers: Vec<HeaderRowDraft>,
    confirm_delete: bool,
    busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

/// 打开「编辑 MCP 服务连接与鉴权头」抽屉（支持修改端点 URL、增加/删除/轮换任意鉴权头或删除服务）。
pub(super) fn open_edit_mcp_server_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    server: McpServerInfo,
) {
    let title = format!("编辑 MCP 服务 · {}", server.label);
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("服务展示名")
            .default_value(server.label.clone())
    });
    let url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://mcp.example.com/mcp")
            .default_value(server.url.clone())
    });
    let headers: Vec<HeaderRowDraft> = server
        .auth_headers
        .iter()
        .map(|h| {
            let mask = h.keys.first().map(|k| k.masked.clone());
            HeaderRowDraft {
                name_input: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("请求头名，如 authorization / CONTEXT7_API_KEY")
                        .default_value(h.name.clone())
                }),
                secret_input: cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .placeholder(if let Some(m) = &mask {
                            format!("当前 {m}（留空保留原密钥，填写新值立即轮换）")
                        } else {
                            "填写密钥（加密存入 KeyPool）".into()
                        })
                }),
                bearer: h.bearer,
                existing_pool: Some(h.pool.clone()),
                existing_mask: mask,
            }
        })
        .collect();
    let view = cx.new(|_| McpServerEditSheetView {
        tx,
        server,
        label_input,
        url_input,
        headers,
        confirm_delete: false,
        busy: false,
        error: None,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(540.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl McpServerEditSheetView {
    fn add_header_row(
        &mut self,
        default_name: &str,
        bearer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.headers.push(HeaderRowDraft {
            name_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("请求头名，如 authorization / CONTEXT7_API_KEY / x-api-key")
                    .default_value(default_name.to_string())
            }),
            secret_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("粘贴密钥（落盘即加密）")
            }),
            bearer,
            existing_pool: None,
            existing_mask: None,
        });
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label_input.read(cx).value().trim().to_string();
        let url = self.url_input.read(cx).value().trim().to_string();
        if label.is_empty() || url.is_empty() {
            self.error = Some("服务名称与 Streamable HTTP URL 均不能为空".into());
            cx.notify();
            return;
        }
        let mut auth_headers = Vec::new();
        for row in &self.headers {
            let name = row.name_input.read(cx).value().trim().to_string();
            let secret = row.secret_input.read(cx).value().trim().to_string();
            if name.is_empty() {
                self.error = Some("存在空白请求头名称，请填写或移除该行".into());
                cx.notify();
                return;
            }
            if secret.is_empty() && row.existing_pool.is_none() {
                self.error = Some(format!("新增请求头「{name}」时必须填写密钥"));
                cx.notify();
                return;
            }
            auth_headers.push(McpAuthHeaderInput {
                name: name.clone(),
                bearer: row.bearer,
                pool: row.existing_pool.clone(),
                secret: (!secret.is_empty()).then_some(secret),
                label: Some(name),
            });
        }

        self.busy = true;
        self.error = None;
        let req = Request::McpUpdateServer {
            id: self.server.id.clone(),
            req: UpdateMcpServerRequest {
                plugin_id: Some(self.server.plugin_id.clone()),
                label: Some(label),
                url: Some(url),
                auth_headers: Some(auth_headers),
            },
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    fn delete_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let req = Request::McpDeleteServer {
            id: self.server.id.clone(),
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for McpServerEditSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        body = body
            .child(field_label("服务名称", Some(&self.server.id), cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                "Streamable HTTP 端点 URL",
                Some("修改域名时自动授权出站白名单"),
                cx,
            ))
            .child(Input::new(&self.url_input))
            .child(
                div()
                    .pt_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_medium().child("鉴权请求头与密钥"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("mcp-edit-add-bearer")
                                    .label("+ Bearer 令牌")
                                    .outline()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_header_row("authorization", true, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("mcp-edit-add-custom")
                                    .label("+ 自定义请求头")
                                    .outline()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_header_row("x-api-key", false, window, cx);
                                    })),
                            ),
                    ),
            );

        if self.headers.is_empty() {
            body = body.child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(cx.theme().muted)
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("当前无鉴权请求头（匿名访问）。可点击上方添加 Bearer 令牌或自定义头（如 CONTEXT7_API_KEY）。"),
            );
        } else {
            for (idx, row) in self.headers.iter().enumerate() {
                body = body.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().flex_1().child(Input::new(&row.name_input)))
                                .child(
                                    Checkbox::new(SharedString::from(format!(
                                        "mcp-edit-bearer-{idx}"
                                    )))
                                    .label("Bearer 前缀")
                                    .checked(row.bearer)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(h) = this.headers.get_mut(idx) {
                                            h.bearer = *checked;
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "mcp-edit-rm-hdr-{idx}"
                                    )))
                                    .label("移除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if idx < this.headers.len() {
                                            this.headers.remove(idx);
                                        }
                                        cx.notify();
                                    })),
                                ),
                        )
                        .child(Input::new(&row.secret_input).mask_toggle())
                        .when_some(row.existing_mask.clone(), |d, mask| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "已加密绑定 KeyPool `{}`（当前掩码 {mask}，留空保持不变）",
                                        row.existing_pool.as_deref().unwrap_or("")
                                    )),
                            )
                        }),
                );
            }
        }

        let delete_ctrl = if self.confirm_delete {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("mcp-edit-del-confirm")
                        .label("确认永久删除服务")
                        .danger()
                        .compact()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.delete_server(window, cx);
                        })),
                )
                .child(
                    Button::new("mcp-edit-del-abort")
                        .label("取消")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_delete = false;
                            cx.notify();
                        })),
                )
        } else {
            div().child(
                Button::new("mcp-edit-del")
                    .label("删除此 MCP 服务")
                    .danger()
                    .ghost()
                    .compact()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_delete = true;
                        cx.notify();
                    })),
            )
        };

        body.child(
            div()
                .pt_2()
                .flex()
                .items_center()
                .justify_between()
                .child(delete_ctrl)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("mcp-edit-cancel")
                                .label("取消")
                                .ghost()
                                .disabled(self.busy)
                                .on_click(|_, window, cx| window.close_sheet(cx)),
                        )
                        .child(
                            Button::new("mcp-edit-save")
                                .label("保存配置")
                                .primary()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(window, cx);
                                })),
                        ),
                ),
        )
    }
}

// =========================================================================
// 4. 联网搜索源新增 / 编辑抽屉（web_search / fetch）
// =========================================================================

const SEARCH_KINDS: [(&str, &str); 5] = [
    ("anysearch", "AnySearch（支持无 Key 匿名 + extract）"),
    ("tavily", "Tavily（支持 search + extract）"),
    ("exa", "Exa（支持 search + extract）"),
    ("brave", "Brave Search（仅 search）"),
    ("searxng", "SearXNG（自建实例）"),
];

struct SearchSourceSheetView {
    tx: UnboundedSender<Command>,
    plugin_id: String,
    existing: Vec<SearchSourceDraft>,
    edit_index: Option<usize>,
    kind_idx: usize,
    id_input: Entity<InputState>,
    base_url_input: Entity<InputState>,
    pool_input: Entity<InputState>,
    enabled: bool,
    busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

/// 打开「新增/编辑联网搜索源」抽屉（供 `web_search` 与 `fetch` 使用）。
pub(super) fn open_search_source_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin_id: String,
    existing: Vec<SearchSourceDraft>,
    edit_index: Option<usize>,
    preset_kind: Option<&str>,
) {
    let cur = edit_index.and_then(|i| existing.get(i)).cloned();
    let kind_idx = cur
        .as_ref()
        .and_then(|c| SEARCH_KINDS.iter().position(|(k, _)| *k == c.kind))
        .or_else(|| preset_kind.and_then(|pk| SEARCH_KINDS.iter().position(|(k, _)| *k == pk)))
        .or_else(|| {
            SEARCH_KINDS.iter().position(|(k, _)| {
                !existing
                    .iter()
                    .any(|s| s.kind.eq_ignore_ascii_case(k) || s.id.eq_ignore_ascii_case(k))
            })
        })
        .unwrap_or(0);
    let default_kind = SEARCH_KINDS[kind_idx].0;
    let id_default = cur
        .as_ref()
        .map(|c| c.id.clone())
        .unwrap_or_else(|| default_kind.to_string());
    let base_default = cur
        .as_ref()
        .map(|c| c.base_url.clone())
        .unwrap_or_else(|| default_search_base_url(default_kind).to_string());
    let pool_default = cur
        .as_ref()
        .and_then(|c| c.pool.clone())
        .unwrap_or_else(|| {
            if default_kind == "searxng" {
                String::new()
            } else {
                default_kind.to_string()
            }
        });
    let enabled = cur.as_ref().is_none_or(|c| c.enabled);

    let title = if edit_index.is_some() {
        format!("编辑搜索源 · {id_default}")
    } else {
        "添加联网搜索源".to_string()
    };
    let id_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("搜索源 ID，如 anysearch / tavily / searx")
            .default_value(id_default)
    });
    let base_url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://api.anysearch.com")
            .default_value(base_default)
    });
    let pool_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("留空表示匿名无 Key（AnySearch/SearXNG 支持）")
            .default_value(pool_default)
    });

    let view = cx.new(|_| SearchSourceSheetView {
        tx,
        plugin_id,
        existing,
        edit_index,
        kind_idx,
        id_input,
        base_url_input,
        pool_input,
        enabled,
        busy: false,
        error: None,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl SearchSourceSheetView {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = SEARCH_KINDS[self.kind_idx].0.to_string();
        let id = self.id_input.read(cx).value().trim().to_string();
        let base_url = self.base_url_input.read(cx).value().trim().to_string();
        let pool_raw = self.pool_input.read(cx).value().trim().to_string();
        if id.is_empty() {
            self.error = Some("搜索源 ID 不能为空".into());
            cx.notify();
            return;
        }
        if kind == "searxng" && base_url.is_empty() {
            self.error = Some("SearXNG 必须填写自建实例 Base URL".into());
            cx.notify();
            return;
        }
        let draft = SearchSourceDraft {
            id: id.clone(),
            kind: kind.clone(),
            base_url: if base_url.is_empty() {
                default_search_base_url(&kind).to_string()
            } else {
                base_url
            },
            pool: (!pool_raw.is_empty()).then_some(pool_raw),
            enabled: self.enabled,
        };
        let mut next = self.existing.clone();
        if let Some(idx) = self.edit_index {
            if idx < next.len() {
                next[idx] = draft;
            }
        } else {
            if next.iter().any(|s| s.id == id) {
                self.error = Some(format!("搜索源 ID「{id}」已存在"));
                cx.notify();
                return;
            }
            next.push(draft);
        }

        self.busy = true;
        self.error = None;
        let req = Request::SaveSearchSources {
            plugin_id: self.plugin_id.clone(),
            sources: next,
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for SearchSourceSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        let mut presets = div().flex().flex_wrap().gap_2();
        for (i, (kind, label)) in SEARCH_KINDS.iter().enumerate() {
            let k = (*kind).to_string();
            presets = presets.child(
                Button::new(SharedString::from(format!("search-kind-{i}")))
                    .label(*label)
                    .when(i == self.kind_idx, |b| b.primary())
                    .when(i != self.kind_idx, |b| b.outline())
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.kind_idx = i;
                        if this.edit_index.is_none() {
                            this.id_input.update(cx, |s, cx| {
                                s.set_value(k.clone(), window, cx);
                            });
                            this.base_url_input.update(cx, |s, cx| {
                                s.set_value(default_search_base_url(&k).to_string(), window, cx);
                            });
                            this.pool_input.update(cx, |s, cx| {
                                let p = if k == "searxng" {
                                    String::new()
                                } else {
                                    k.clone()
                                };
                                s.set_value(p, window, cx);
                            });
                        }
                        cx.notify();
                    })),
            );
        }

        body.child(field_label("搜索引擎类型", None, cx))
            .child(presets)
            .child(field_label("搜索源 ID", Some("唯一标识"), cx))
            .child(Input::new(&self.id_input))
            .child(field_label("端点 Base URL", Some("默认使用官方地址"), cx))
            .child(Input::new(&self.base_url_input))
            .child(field_label(
                "关联 KeyPool 池名",
                Some("添加后可在卡片内直接添加/修改 API Key"),
                cx,
            ))
            .child(Input::new(&self.pool_input))
            .child(
                Switch::new("search-source-enabled")
                    .label("启用此搜索源")
                    .checked(self.enabled)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.enabled = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .pt_2()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("search-src-cancel")
                            .label("取消")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("search-src-save")
                            .label("保存搜索源")
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(window, cx);
                            })),
                    ),
            )
    }
}

// =========================================================================
// 5. `provider-std` 自定义上游实例抽屉
// =========================================================================

struct StdInstancePreset {
    label: &'static str,
    id: &'static str,
    protocol_idx: usize,
    base_url: &'static str,
}

const STD_PRESETS: [StdInstancePreset; 4] = [
    StdInstancePreset {
        label: "DeepSeek",
        id: "deepseek",
        protocol_idx: 0,
        base_url: "https://api.deepseek.com",
    },
    StdInstancePreset {
        label: "OpenRouter",
        id: "openrouter",
        protocol_idx: 0,
        base_url: "https://openrouter.ai/api",
    },
    StdInstancePreset {
        label: "SiliconFlow",
        id: "siliconflow",
        protocol_idx: 0,
        base_url: "https://api.siliconflow.cn",
    },
    StdInstancePreset {
        label: "Ollama (本机)",
        id: "ollama",
        protocol_idx: 0,
        base_url: "http://127.0.0.1:11434",
    },
];

fn slugify_ascii_id(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace() || lower == '.')
            && !out.is_empty()
            && !prev_dash
        {
            out.push(if lower == '_' { '_' } else { '-' });
            prev_dash = true;
        }
    }
    out.trim_matches(['-', '_']).to_string()
}

/// 当用户未手动填写 `id` 时，自动从展示名称或 `base_url` 主机名推导合法的小写实例 ID（同步作为默认 KeyPool 名）。
fn derive_std_instance_id(raw_id: &str, label: &str, base_url: &str) -> String {
    let explicit = raw_id.trim().to_ascii_lowercase();
    if !explicit.is_empty() {
        return explicit;
    }
    let from_label = slugify_ascii_id(label);
    if !from_label.is_empty() {
        return from_label;
    }
    let trimmed = base_url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default();
    let host = host.strip_prefix("api.").unwrap_or(host);
    let primary_label = host.split('.').next().unwrap_or_default();
    slugify_ascii_id(primary_label)
}

struct ProviderStdInstanceSheetView {
    tx: UnboundedSender<Command>,
    is_new: bool,
    id_input: Entity<InputState>,
    label_input: Entity<InputState>,
    base_url_input: Entity<InputState>,
    secret_input: Option<Entity<InputState>>,
    protocol_idx: usize,
    busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

const STD_PROTOCOLS: [&str; 3] = ["openai", "anthropic", "gemini"];
const STD_PROTOCOL_LABELS: [&str; 3] = ["OpenAI 兼容", "Anthropic", "Gemini"];

/// 打开「新增/编辑 `provider-std` 自定义供应商实例」抽屉（支持模板一键填充、自动推导 KeyPool、可选同步绑定初始 API Key，并自动授权主机白名单）。
pub(super) fn open_provider_std_instance_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    existing: Option<(String, String, String, String)>,
) {
    let is_new = existing.is_none();
    let (id, label, proto, url) = existing.unwrap_or_else(|| {
        (
            String::new(),
            String::new(),
            "openai".to_string(),
            String::new(),
        )
    });
    let protocol_idx = STD_PROTOCOLS.iter().position(|p| *p == proto).unwrap_or(0);
    let title = if is_new {
        "添加自定义 OpenAI / Anthropic / Gemini 实例".to_string()
    } else {
        format!("编辑自定义供应商实例 · {id}")
    };
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("展示名称，如 DeepSeek / 公司内网 vLLM")
            .default_value(label)
    });
    let base_url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://api.deepseek.com")
            .default_value(url)
    });
    let id_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("留空自动按名称或域名推导（同时作为 KeyPool 名）")
            .default_value(id)
    });
    let secret_input = is_new.then(|| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("选填：填写后创建实例时直接加密写入 KeyPool")
        })
    });
    let focus_target = label_input.clone();
    let view = cx.new(|_| ProviderStdInstanceSheetView {
        tx,
        is_new,
        id_input,
        label_input,
        base_url_input,
        secret_input,
        protocol_idx,
        busy: false,
        error: None,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl Render for ProviderStdInstanceSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        if self.is_new {
            let cur_id = self.id_input.read(cx).value().trim().to_ascii_lowercase();
            let mut presets = div().flex().flex_wrap().gap_2();
            for (idx, preset) in STD_PRESETS.iter().enumerate() {
                let active = cur_id == preset.id;
                presets = presets.child(
                    Button::new(SharedString::from(format!("std-preset-{idx}")))
                        .label(preset.label)
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.outline())
                        .compact()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.protocol_idx = preset.protocol_idx;
                            this.label_input.update(cx, |s, cx| {
                                s.set_value(preset.label.to_string(), window, cx);
                            });
                            this.id_input.update(cx, |s, cx| {
                                s.set_value(preset.id.to_string(), window, cx);
                            });
                            this.base_url_input.update(cx, |s, cx| {
                                s.set_value(preset.base_url.to_string(), window, cx);
                            });
                            cx.notify();
                        })),
                );
            }
            body = body
                .child(field_label("常用上游模板（一键填充）", None, cx))
                .child(presets);
        }

        let mut protos = div().flex().gap_2();
        for (i, label) in STD_PROTOCOL_LABELS.iter().enumerate() {
            protos = protos.child(
                Button::new(SharedString::from(format!("std-proto-{i}")))
                    .label(*label)
                    .when(i == self.protocol_idx, |b| b.primary())
                    .when(i != self.protocol_idx, |b| b.outline())
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.protocol_idx = i;
                        cx.notify();
                    })),
            );
        }

        let raw_id = self.id_input.read(cx).value().to_string();
        let raw_label = self.label_input.read(cx).value().to_string();
        let raw_url = self.base_url_input.read(cx).value().to_string();
        let derived_id = derive_std_instance_id(&raw_id, &raw_label, &raw_url);
        let pool_preview = if derived_id.is_empty() {
            "自动关联凭据池：填写名称或 Base URL 后自动推导".to_string()
        } else {
            format!("自动关联凭据池：provider-std / {derived_id}")
        };

        body = body
            .child(field_label("上游协议方言", None, cx))
            .child(protos)
            .child(field_label("展示名称", None, cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                "Base URL",
                Some("保存时自动将主机加入 provider-std 白名单"),
                cx,
            ))
            .child(Input::new(&self.base_url_input))
            .child(field_label(
                "实例 ID（选填，留空自动推导）",
                Some("仅限小写字母、数字、-、_"),
                cx,
            ))
            .child(Input::new(&self.id_input))
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(cx.theme().muted)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(pool_preview),
            );

        if let Some(secret_in) = &self.secret_input {
            body = body
                .child(field_label(
                    "初始 API Key（选填）",
                    Some("保存实例后自动加密绑定，省去二次添加"),
                    cx,
                ))
                .child(Input::new(secret_in).mask_toggle());
        }

        body.child(
            div()
                .pt_2()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("std-inst-cancel")
                        .label("取消")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .child(
                    Button::new("std-inst-save")
                        .label("保存实例")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let raw_id = this.id_input.read(cx).value().to_string();
                            let label = this.label_input.read(cx).value().trim().to_string();
                            let base_url =
                                this.base_url_input.read(cx).value().trim().to_string();
                            let id = derive_std_instance_id(&raw_id, &label, &base_url);
                            if id.is_empty() {
                                this.error =
                                    Some("请填写展示名称、Base URL 或英文实例 ID".into());
                                cx.notify();
                                return;
                            }
                            let protocol = STD_PROTOCOLS[this.protocol_idx].to_string();
                            let init_secret = this
                                .secret_input
                                .as_ref()
                                .map(|s| s.read(cx).value().trim().to_string())
                                .filter(|s| !s.is_empty());
                            let pool_for_key = id.clone();
                            let tx_key = this.tx.clone();
                            this.busy = true;
                            this.error = None;
                            this._task = Some(send_hub_request(
                                this.tx.clone(),
                                Request::SaveProviderStdInstance {
                                    id,
                                    label,
                                    protocol,
                                    base_url,
                                },
                                window,
                                cx,
                                move |view, res, window, cx| match res {
                                    Ok(_) => {
                                        if let Some(secret) = init_secret {
                                            view._task = Some(send_hub_request(
                                                tx_key,
                                                Request::AddPoolKey {
                                                    plugin: "provider-std".into(),
                                                    pool: pool_for_key,
                                                    req: AddPoolKeyRequest {
                                                        label: "default".into(),
                                                        secret,
                                                        weight: 1,
                                                        priority: 0,
                                                    },
                                                },
                                                window,
                                                cx,
                                                |view, res, window, cx| {
                                                    view.busy = false;
                                                    match res {
                                                        Ok(_) => window.close_sheet(cx),
                                                        Err(e) => view.error = Some(format!(
                                                            "实例已保存，但初始 Key 绑定失败：{e}"
                                                        )),
                                                    }
                                                },
                                            ));
                                        } else {
                                            view.busy = false;
                                            window.close_sheet(cx);
                                        }
                                    }
                                    Err(e) => {
                                        view.busy = false;
                                        view.error = Some(e);
                                    }
                                },
                            ));
                            cx.notify();
                        })),
                ),
        )
    }
}

// =========================================================================
// 6. `router-core` 模型路由与逻辑别名编辑器抽屉
// =========================================================================

/// 单个供应商已发现的上游模型选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RouteModelOption {
    pub(super) id: String,
    pub(super) protocols: Vec<String>,
}

/// 路由编辑器中自动识别的已安装供应商选项（含默认凭据池、多池与上游模型目录）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RouteProviderOption {
    pub(super) plugin_id: String,
    pub(super) provider_id: String,
    pub(super) name: String,
    pub(super) default_pool: String,
    pub(super) pools: Vec<String>,
    pub(super) default_protocols: Vec<String>,
    pub(super) models: Vec<RouteModelOption>,
    pub(super) has_keys: bool,
}

/// 路由编辑器中可选的对等节点选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RoutePeerOption {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) model_count: usize,
}

/// 路由编辑器自动汇总目录（供应商插件 + 对等节点）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RouteCatalog {
    pub(super) providers: Vec<RouteProviderOption>,
    pub(super) peers: Vec<RoutePeerOption>,
}

impl RouteCatalog {
    fn find_provider(&self, plugin: &str, provider: &str) -> Option<&RouteProviderOption> {
        self.providers
            .iter()
            .find(|p| p.plugin_id == plugin && p.provider_id == provider)
    }

    fn model_belongs_to_any_other(&self, model: &str, plugin: &str, provider: &str) -> bool {
        self.providers.iter().any(|p| {
            (p.plugin_id != plugin || p.provider_id != provider)
                && p.models.iter().any(|m| m.id == model)
        })
    }

    fn default_candidate_draft(&self) -> RouterCandidateDraft {
        if let Some(opt) = self.providers.first() {
            RouterCandidateDraft {
                is_peer: false,
                plugin: opt.plugin_id.clone(),
                provider: opt.provider_id.clone(),
                pool: if opt.default_pool == opt.provider_id {
                    String::new()
                } else {
                    opt.default_pool.clone()
                },
                peer_id: String::new(),
                model: opt.models.first().map(|m| m.id.clone()).unwrap_or_default(),
                protocols: opt
                    .models
                    .first()
                    .filter(|m| !m.protocols.is_empty())
                    .map(|m| m.protocols.clone())
                    .unwrap_or_else(|| opt.default_protocols.clone()),
            }
        } else {
            RouterCandidateDraft::default()
        }
    }
}

fn parse_protocol_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn toggle_protocol_csv(raw: &str, proto: &str) -> String {
    let mut list = parse_protocol_csv(raw);
    if let Some(pos) = list.iter().position(|p| p == proto) {
        if list.len() > 1 {
            list.remove(pos);
        }
    } else {
        list.push(proto.to_string());
    }
    list.join(",")
}

struct CandidateRowInputs {
    is_peer: bool,
    manual_override: bool,
    plugin: Entity<InputState>,
    provider: Entity<InputState>,
    pool: Entity<InputState>,
    peer_id: Entity<InputState>,
    model: Entity<InputState>,
    protocols: Entity<InputState>,
}

struct RouterRouteSheetView {
    tx: UnboundedSender<Command>,
    router_settings: Value,
    original_name: Option<String>,
    name_input: Entity<InputState>,
    round_robin: bool,
    allow_cross_zone: bool,
    candidates: Vec<CandidateRowInputs>,
    catalog: RouteCatalog,
    busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

/// 打开「新增/编辑 `router-core` 模型路由」抽屉（按已安装供应商插件与上游模型目录自动生成点选界面）。
pub(super) fn open_router_route_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    router_settings: Value,
    edit_route_name: Option<String>,
    prefill: Option<RouterRouteDraft>,
    catalog: RouteCatalog,
) {
    let routes = router_routes_from_settings(&router_settings);
    let existing = edit_route_name
        .as_deref()
        .and_then(|name| routes.iter().find(|r| r.name == name))
        .cloned()
        .or(prefill);
    let title = match &edit_route_name {
        Some(n) => format!("编辑模型路由 · {n}"),
        None => "新增模型路由".to_string(),
    };
    let name_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("对外暴露的模型名，如 glm-4.7 / gpt-4o / code-model")
            .default_value(
                existing
                    .as_ref()
                    .map(|r| r.name.clone())
                    .unwrap_or_default(),
            )
    });
    let round_robin = existing
        .as_ref()
        .is_some_and(|r| r.strategy == "round_robin");
    let allow_cross_zone = existing
        .as_ref()
        .is_some_and(|r| r.allow_cross_zone_fallback);
    let make_cand =
        |c: RouterCandidateDraft, catalog: &RouteCatalog, window: &mut Window, cx: &mut App| {
            let manual_override = if c.is_peer {
                false
            } else {
                catalog.providers.is_empty()
                    || catalog.find_provider(&c.plugin, &c.provider).is_none()
            };
            CandidateRowInputs {
                is_peer: c.is_peer,
                manual_override,
                plugin: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("插件 ID，如 provider-glm")
                        .default_value(c.plugin)
                }),
                provider: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("供应商 ID，如 glm")
                        .default_value(c.provider)
                }),
                pool: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("KeyPool（留空同供应商 ID）")
                        .default_value(c.pool)
                }),
                peer_id: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("对等节点 ID，如 corp-gpu")
                        .default_value(c.peer_id)
                }),
                model: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("上游模型 ID（可直接点选上方模型或手填）")
                        .default_value(c.model)
                }),
                protocols: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("openai,anthropic,gemini（留空默认 openai）")
                        .default_value(c.protocols.join(","))
                }),
            }
        };
    let candidates: Vec<CandidateRowInputs> = existing
        .map(|r| r.candidates)
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| vec![catalog.default_candidate_draft()])
        .into_iter()
        .map(|c| make_cand(c, &catalog, window, cx))
        .collect();

    let view = cx.new(|_| RouterRouteSheetView {
        tx,
        router_settings,
        original_name: edit_route_name,
        name_input,
        round_robin,
        allow_cross_zone,
        candidates,
        catalog,
        busy: false,
        error: None,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(580.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl RouterRouteSheetView {
    fn push_candidate(
        &mut self,
        draft: RouterCandidateDraft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let manual_override = if draft.is_peer {
            false
        } else {
            self.catalog.providers.is_empty()
                || self
                    .catalog
                    .find_provider(&draft.plugin, &draft.provider)
                    .is_none()
        };
        self.candidates.push(CandidateRowInputs {
            is_peer: draft.is_peer,
            manual_override,
            plugin: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("插件 ID，如 provider-glm")
                    .default_value(draft.plugin)
            }),
            provider: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("供应商 ID，如 glm")
                    .default_value(draft.provider)
            }),
            pool: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("KeyPool（留空同供应商 ID）")
                    .default_value(draft.pool)
            }),
            peer_id: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("对等节点 ID")
                    .default_value(draft.peer_id)
            }),
            model: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("上游模型 ID")
                    .default_value(draft.model)
            }),
            protocols: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("openai,anthropic")
                    .default_value(draft.protocols.join(","))
            }),
        });
        cx.notify();
    }

    fn apply_provider_choice(
        &mut self,
        cand_idx: usize,
        opt_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(opt) = self.catalog.providers.get(opt_idx).cloned() else {
            return;
        };
        let Some(cand) = self.candidates.get_mut(cand_idx) else {
            return;
        };
        let cur_model = cand.model.read(cx).value().trim().to_string();
        let should_swap_model = cur_model.is_empty()
            || self.catalog.model_belongs_to_any_other(
                &cur_model,
                &opt.plugin_id,
                &opt.provider_id,
            );

        cand.manual_override = false;
        cand.plugin.update(cx, |s, cx| {
            s.set_value(opt.plugin_id.clone(), window, cx);
        });
        cand.provider.update(cx, |s, cx| {
            s.set_value(opt.provider_id.clone(), window, cx);
        });
        let pool_val = if opt.default_pool == opt.provider_id {
            String::new()
        } else {
            opt.default_pool.clone()
        };
        cand.pool.update(cx, |s, cx| {
            s.set_value(pool_val, window, cx);
        });
        let next_protos = if should_swap_model {
            if let Some(first_model) = opt.models.first() {
                cand.model.update(cx, |s, cx| {
                    s.set_value(first_model.id.clone(), window, cx);
                });
                if self.name_input.read(cx).value().trim().is_empty() {
                    self.name_input.update(cx, |s, cx| {
                        s.set_value(first_model.id.clone(), window, cx);
                    });
                }
                if first_model.protocols.is_empty() {
                    opt.default_protocols.clone()
                } else {
                    first_model.protocols.clone()
                }
            } else {
                if !cur_model.is_empty() {
                    cand.model.update(cx, |s, cx| {
                        s.set_value(String::new(), window, cx);
                    });
                }
                opt.default_protocols.clone()
            }
        } else {
            opt.default_protocols.clone()
        };
        cand.protocols.update(cx, |s, cx| {
            s.set_value(next_protos.join(","), window, cx);
        });
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.error = Some("路由模型名称不能为空".into());
            cx.notify();
            return;
        }
        let mut cands = Vec::new();
        for c in &self.candidates {
            let model = c.model.read(cx).value().trim().to_string();
            if c.is_peer {
                let peer_id = c.peer_id.read(cx).value().trim().to_string();
                if peer_id.is_empty() {
                    self.error = Some("对等节点候选必须选择或填写节点 ID".into());
                    cx.notify();
                    return;
                }
                cands.push(RouterCandidateDraft {
                    is_peer: true,
                    peer_id,
                    model,
                    ..RouterCandidateDraft::default()
                });
            } else {
                let plugin = c.plugin.read(cx).value().trim().to_string();
                let provider = c.provider.read(cx).value().trim().to_string();
                let pool = c.pool.read(cx).value().trim().to_string();
                let protocols = parse_protocol_csv(c.protocols.read(cx).value().as_ref());
                if plugin.is_empty() || provider.is_empty() {
                    self.error =
                        Some("本机供应商候选必须选择已安装供应商或填写插件/供应商 ID".into());
                    cx.notify();
                    return;
                }
                cands.push(RouterCandidateDraft {
                    is_peer: false,
                    plugin,
                    provider,
                    pool,
                    peer_id: String::new(),
                    model,
                    protocols,
                });
            }
        }
        if cands.is_empty() {
            self.error = Some("至少需要配置 1 个候选目标".into());
            cx.notify();
            return;
        }

        let mut routes = router_routes_from_settings(&self.router_settings);
        let aliases = router_aliases_from_settings(&self.router_settings);
        let mut default_route = self
            .router_settings
            .get("default_route")
            .and_then(Value::as_str)
            .map(str::to_string);
        let new_route = RouterRouteDraft {
            name: name.clone(),
            strategy: if self.round_robin {
                "round_robin".into()
            } else {
                "failover".into()
            },
            allow_cross_zone_fallback: self.allow_cross_zone,
            candidates: cands,
        };
        if let Some(orig) = &self.original_name {
            if let Some(slot) = routes.iter_mut().find(|r| r.name == *orig) {
                *slot = new_route;
            } else {
                routes.push(new_route);
            }
            if default_route.as_deref() == Some(orig.as_str()) {
                default_route = Some(name);
            }
        } else {
            if routes.iter().any(|r| r.name == name) {
                self.error = Some(format!("路由名称「{name}」已存在"));
                cx.notify();
                return;
            }
            routes.push(new_route);
        }
        let next = apply_router_settings(
            &self.router_settings,
            &routes,
            default_route.as_deref(),
            &aliases,
        );
        self.busy = true;
        self.error = None;
        self._task = Some(send_hub_request(
            self.tx.clone(),
            Request::SaveRouterSettings(next),
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for RouterRouteSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        body = body
            .child(field_label(
                "路由模型名",
                Some("对外暴露给 Agent 的模型 ID（点选下方模型时会自动回填）"),
                cx,
            ))
            .child(Input::new(&self.name_input))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("rt-strat-failover")
                                    .label("故障转移 (Failover)")
                                    .when(!self.round_robin, |b| b.primary())
                                    .when(self.round_robin, |b| b.outline())
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.round_robin = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("rt-strat-rr")
                                    .label("轮询 (Round Robin)")
                                    .when(self.round_robin, |b| b.primary())
                                    .when(!self.round_robin, |b| b.outline())
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.round_robin = true;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        Switch::new("rt-cross-zone")
                            .label("允许跨安全域回退")
                            .checked(self.allow_cross_zone)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.allow_cross_zone = *checked;
                                cx.notify();
                            })),
                    ),
            );

        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .child("候选目标链（按顺序回退/轮询）"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("rt-add-provider-cand")
                                .label("+ 本机供应商")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let draft = this.catalog.default_candidate_draft();
                                    this.push_candidate(draft, window, cx);
                                })),
                        )
                        .child(
                            Button::new("rt-add-peer-cand")
                                .label("+ 对等节点")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let peer_id = this
                                        .catalog
                                        .peers
                                        .first()
                                        .map(|p| p.id.clone())
                                        .unwrap_or_default();
                                    this.push_candidate(
                                        RouterCandidateDraft {
                                            is_peer: true,
                                            peer_id,
                                            ..RouterCandidateDraft::default()
                                        },
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                ),
        );

        for (idx, cand) in self.candidates.iter().enumerate() {
            let mut header_actions = div().flex().items_center().gap_1();
            if !cand.is_peer && !self.catalog.providers.is_empty() {
                let is_manual = cand.manual_override;
                header_actions = header_actions.child(
                    Button::new(SharedString::from(format!("rt-cand-manual-{idx}")))
                        .label(if is_manual {
                            "收起高级"
                        } else {
                            "高级 / 手动"
                        })
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(row) = this.candidates.get_mut(idx) {
                                row.manual_override = !row.manual_override;
                            }
                            cx.notify();
                        })),
                );
            }
            header_actions = header_actions.child(
                Button::new(SharedString::from(format!("rt-del-cand-{idx}")))
                    .label("移除")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if idx < this.candidates.len() {
                            this.candidates.remove(idx);
                        }
                        cx.notify();
                    })),
            );

            let mut card = div()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().font_medium().child(format!(
                            "候选 #{} · {}",
                            idx + 1,
                            if cand.is_peer {
                                "对等节点 Peer"
                            } else {
                                "本机供应商"
                            }
                        )))
                        .child(header_actions),
                );

            if cand.is_peer {
                let cur_peer = cand.peer_id.read(cx).value().trim().to_string();
                if !self.catalog.peers.is_empty() {
                    let mut peer_chips = div().flex().flex_wrap().gap_1();
                    for (p_idx, pr) in self.catalog.peers.iter().enumerate() {
                        let active = cur_peer == pr.id;
                        let pid = pr.id.clone();
                        peer_chips = peer_chips.child(
                            Button::new(SharedString::from(format!("rt-peer-{idx}-{p_idx}")))
                                .label(format!("{} ({} 模型)", pr.name, pr.model_count))
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(row) = this.candidates.get(idx) {
                                        row.peer_id.update(cx, |s, cx| {
                                            s.set_value(pid.clone(), window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    card = card
                        .child(field_label("选择对等节点", None, cx))
                        .child(peer_chips);
                }
                card = card
                    .child(field_label("对等节点 ID", None, cx))
                    .child(Input::new(&cand.peer_id))
                    .child(field_label("远端模型名", None, cx))
                    .child(Input::new(&cand.model));
            } else {
                let cur_plugin = cand.plugin.read(cx).value().trim().to_string();
                let cur_provider = cand.provider.read(cx).value().trim().to_string();
                let cur_pool = cand.pool.read(cx).value().trim().to_string();
                let cur_model = cand.model.read(cx).value().trim().to_string();
                let cur_protos_raw = cand.protocols.read(cx).value().to_string();
                let cur_protos = parse_protocol_csv(&cur_protos_raw);

                if !self.catalog.providers.is_empty() {
                    let mut prov_chips = div().flex().flex_wrap().gap_1();
                    for (opt_idx, opt) in self.catalog.providers.iter().enumerate() {
                        let active = cur_plugin == opt.plugin_id && cur_provider == opt.provider_id;
                        let label = if opt.has_keys {
                            opt.name.clone()
                        } else {
                            format!("{}（未配 Key）", opt.name)
                        };
                        prov_chips = prov_chips.child(
                            Button::new(SharedString::from(format!("rt-prov-{idx}-{opt_idx}")))
                                .label(label)
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_provider_choice(idx, opt_idx, window, cx);
                                })),
                        );
                    }
                    card = card
                        .child(field_label("选择已安装供应商", None, cx))
                        .child(prov_chips);
                }

                let matched_opt = self.catalog.find_provider(&cur_plugin, &cur_provider);
                if let Some(opt) = matched_opt
                    && !opt.models.is_empty()
                {
                    let mut model_chips = div().flex().flex_wrap().gap_1();
                    for (m_idx, m) in opt.models.iter().take(16).enumerate() {
                        let active = cur_model == m.id;
                        let mid = m.id.clone();
                        let mprotos = if m.protocols.is_empty() {
                            opt.default_protocols.join(",")
                        } else {
                            m.protocols.join(",")
                        };
                        model_chips = model_chips.child(
                            Button::new(SharedString::from(format!("rt-mod-{idx}-{m_idx}")))
                                .label(m.id.clone())
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(row) = this.candidates.get(idx) {
                                        row.model.update(cx, |s, cx| {
                                            s.set_value(mid.clone(), window, cx);
                                        });
                                        if !mprotos.is_empty() {
                                            row.protocols.update(cx, |s, cx| {
                                                s.set_value(mprotos.clone(), window, cx);
                                            });
                                        }
                                    }
                                    if this.original_name.is_none()
                                        && this.name_input.read(cx).value().trim().is_empty()
                                    {
                                        this.name_input.update(cx, |s, cx| {
                                            s.set_value(mid.clone(), window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    let model_hint = if opt.models.len() > 16 {
                        format!(
                            "展示前 16 / {} 个已发现模型，其余可在下方直接输入",
                            opt.models.len()
                        )
                    } else {
                        "点选已发现模型，或在下方输入自定义模型 ID".to_string()
                    };
                    card = card
                        .child(field_label("上游模型", Some(&model_hint), cx))
                        .child(model_chips)
                        .child(Input::new(&cand.model));
                } else {
                    card = card
                        .child(field_label(
                            "上游模型 ID",
                            Some("可先拉取上游新模型，或直接输入模型 ID"),
                            cx,
                        ))
                        .child(Input::new(&cand.model));
                }

                if let Some(opt) = matched_opt
                    && opt.pools.len() > 1
                {
                    let mut pool_chips = div().flex().flex_wrap().gap_1();
                    for (p_idx, pool_name) in opt.pools.iter().enumerate() {
                        let active = if cur_pool.is_empty() {
                            *pool_name == opt.default_pool
                        } else {
                            cur_pool == *pool_name
                        };
                        let next_pool = if *pool_name == opt.provider_id {
                            String::new()
                        } else {
                            pool_name.clone()
                        };
                        pool_chips = pool_chips.child(
                            Button::new(SharedString::from(format!("rt-pool-{idx}-{p_idx}")))
                                .label(pool_name.clone())
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(row) = this.candidates.get(idx) {
                                        row.pool.update(cx, |s, cx| {
                                            s.set_value(next_pool.clone(), window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    card = card
                        .child(field_label("凭据池 KeyPool", None, cx))
                        .child(pool_chips);
                }

                if cand.manual_override {
                    let mut proto_chips = div().flex().flex_wrap().gap_1();
                    for (pt_idx, proto) in STD_PROTOCOLS.iter().enumerate() {
                        let active = cur_protos.iter().any(|p| p == proto);
                        let p_str = (*proto).to_string();
                        proto_chips = proto_chips.child(
                            Button::new(SharedString::from(format!("rt-proto-{idx}-{pt_idx}")))
                                .label(proto.to_uppercase())
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(row) = this.candidates.get(idx) {
                                        let updated = toggle_protocol_csv(
                                            row.protocols.read(cx).value().as_ref(),
                                            &p_str,
                                        );
                                        row.protocols.update(cx, |s, cx| {
                                            s.set_value(updated, window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    card = card
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(field_label("插件 ID", None, cx))
                                        .child(Input::new(&cand.plugin)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(field_label("供应商 ID", None, cx))
                                        .child(Input::new(&cand.provider)),
                                ),
                        )
                        .child(field_label("凭据池 KeyPool（留空同供应商 ID）", None, cx))
                        .child(Input::new(&cand.pool))
                        .child(field_label("支持协议", None, cx))
                        .child(proto_chips)
                        .child(Input::new(&cand.protocols));
                } else {
                    let eff_pool = if cur_pool.is_empty() {
                        if cur_provider.is_empty() {
                            "-"
                        } else {
                            cur_provider.as_str()
                        }
                    } else {
                        cur_pool.as_str()
                    };
                    let eff_protos = if cur_protos.is_empty() {
                        "openai".to_string()
                    } else {
                        cur_protos.join(", ")
                    };
                    card = card.child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(cx.theme().muted)
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "自动绑定：{cur_plugin} / {cur_provider} · 凭据池 {eff_pool} · 协议 {eff_protos}"
                            )),
                    );
                }
            }
            body = body.child(card);
        }

        body.child(
            div()
                .pt_2()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("rt-cancel")
                        .label("取消")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .child(
                    Button::new("rt-save")
                        .label("保存路由")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save(window, cx);
                        })),
                ),
        )
    }
}

struct RouterAliasSheetView {
    tx: UnboundedSender<Command>,
    router_settings: Value,
    alias_input: Entity<InputState>,
    target_input: Entity<InputState>,
    route_names: Vec<String>,
    busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

/// 打开「新增/修改 `router-core` 逻辑别名」抽屉。
pub(super) fn open_router_alias_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    router_settings: Value,
    initial: Option<(String, String)>,
    route_names: Vec<String>,
) {
    let (a, t) = initial.unwrap_or_default();
    let title = if a.is_empty() {
        "新增模型逻辑别名".to_string()
    } else {
        format!("编辑逻辑别名 · {a}")
    };
    let alias_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("别名，如 smart / claude-sonnet-4-5")
            .default_value(a)
    });
    let target_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("目标路由名，或 <peer_id>/<model>")
            .default_value(t)
    });
    let view = cx.new(|_| RouterAliasSheetView {
        tx,
        router_settings,
        alias_input,
        target_input,
        route_names,
        busy: false,
        error: None,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(460.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl Render for RouterAliasSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        body = body
            .child(field_label(
                "别名名称",
                Some("Agent 请求时使用的逻辑模型名"),
                cx,
            ))
            .child(Input::new(&self.alias_input))
            .child(field_label("目标路由或对等节点模型", None, cx))
            .child(Input::new(&self.target_input));

        if !self.route_names.is_empty() {
            let cur_target = self.target_input.read(cx).value().trim().to_string();
            let mut pills = div().flex().flex_wrap().gap_1();
            for (i, rn) in self.route_names.iter().take(16).enumerate() {
                let target = rn.clone();
                let active = cur_target == *rn;
                pills = pills.child(
                    Button::new(SharedString::from(format!("alias-pick-{i}")))
                        .label(rn.clone())
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.outline())
                        .compact()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.target_input.update(cx, |s, cx| {
                                s.set_value(target.clone(), window, cx);
                            });
                            cx.notify();
                        })),
                );
            }
            body = body
                .child(field_label("快速选择已有路由", None, cx))
                .child(pills);
        }

        body.child(
            div()
                .pt_2()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("alias-cancel")
                        .label("取消")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .child(
                    Button::new("alias-save")
                        .label("保存别名")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let alias = this.alias_input.read(cx).value().trim().to_string();
                            let target = this.target_input.read(cx).value().trim().to_string();
                            if alias.is_empty() || target.is_empty() {
                                this.error = Some("别名名称与目标均不能为空".into());
                                cx.notify();
                                return;
                            }
                            let routes = router_routes_from_settings(&this.router_settings);
                            let mut aliases: BTreeMap<String, String> =
                                router_aliases_from_settings(&this.router_settings);
                            aliases.insert(alias, target);
                            let default_route = this
                                .router_settings
                                .get("default_route")
                                .and_then(Value::as_str);
                            let next = apply_router_settings(
                                &this.router_settings,
                                &routes,
                                default_route,
                                &aliases,
                            );
                            this.busy = true;
                            this.error = None;
                            this._task = Some(send_hub_request(
                                this.tx.clone(),
                                Request::SaveRouterSettings(next),
                                window,
                                cx,
                                |view, res, window, cx| {
                                    view.busy = false;
                                    match res {
                                        Ok(_) => window.close_sheet(cx),
                                        Err(e) => view.error = Some(e),
                                    }
                                },
                            ));
                            cx.notify();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn derive_std_instance_id_uses_explicit_then_label_then_host() {
        assert_eq!(
            derive_std_instance_id("My-Custom", "DeepSeek", "https://api.deepseek.com"),
            "my-custom"
        );
        assert_eq!(
            derive_std_instance_id("", "Company vLLM", "https://llm.corp.local"),
            "company-vllm"
        );
        assert_eq!(
            derive_std_instance_id("", "公司内网模型", "https://api.deepseek.com/v1"),
            "deepseek"
        );
        assert_eq!(derive_std_instance_id("", "", ""), "");
    }

    #[core::prelude::v1::test]
    fn toggle_protocol_csv_adds_removes_and_keeps_last() {
        assert_eq!(
            toggle_protocol_csv("openai", "anthropic"),
            "openai,anthropic"
        );
        assert_eq!(
            toggle_protocol_csv("openai,anthropic", "anthropic"),
            "openai"
        );
        // 保留至少一个协议避免清空
        assert_eq!(toggle_protocol_csv("openai", "openai"), "openai");
    }

    #[core::prelude::v1::test]
    fn default_keypool_option_prefers_first_unconfigured_provider() {
        let opts = vec![
            KeyPoolOption {
                plugin_id: "provider-glm".into(),
                pool: "glm".into(),
                label: "GLM".into(),
                key_count: 1,
                is_quota_pool: false,
            },
            KeyPoolOption {
                plugin_id: "provider-zenmux".into(),
                pool: "zenmux-management".into(),
                label: "ZenMux".into(),
                key_count: 0,
                is_quota_pool: true,
            },
            KeyPoolOption {
                plugin_id: "provider-zenmux".into(),
                pool: "zenmux".into(),
                label: "ZenMux".into(),
                key_count: 0,
                is_quota_pool: false,
            },
        ];
        assert_eq!(default_keypool_option_index(&opts), Some(2));
        assert_eq!(default_keypool_option_index(&[]), None);
    }
}
