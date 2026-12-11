//! 44px 无边框智能接入输入条、解析器、浮动反馈浮层与抽屉行内添加密钥动作。

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, RenderOnce, StatefulInteractiveElement as _, Styled, Window, deferred, div,
};
use zenpie_api::PoolStatus;

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, StatusTone, ZpButton, ZpButtonVariant};

use super::ModelsView;
use super::projection::register_test_target;

/// 44px 页面内输入条的解析结果（不暴露完整明文密钥）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeParseResult {
    /// 推测命中的供应商 / 密钥池标识（如有）。
    pub provider_hint: Option<String>,
    /// 已脱敏的密钥摘要（如 `sk-ant…9f2a`）。
    pub masked_key: String,
}

/// 内部解析 44px 页面内输入条：返回脱敏展示结果与待加密写入的原始密钥明文。
fn parse_intake_with_secret(raw: &str) -> Option<(IntakeParseResult, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 提取可能的 token（支持 KEY=VALUE、Bearer <token>、引号包裹或裸密钥）
    let mut candidate: Option<String> = None;
    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some((_, rhs)) = l.split_once('=') {
            let cleaned = rhs
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_end_matches(';');
            if !cleaned.is_empty() {
                candidate = Some(cleaned.to_string());
                break;
            }
        }
        for tok in l.split_whitespace() {
            let clean = tok
                .trim_matches('"')
                .trim_matches('\'')
                .trim_end_matches('\\');
            if clean.starts_with("sk-")
                || clean.starts_with("zm-")
                || clean.starts_with("mm-")
                || clean.starts_with("AIza")
            {
                candidate = Some(clean.to_string());
                break;
            }
        }
        if candidate.is_some() {
            break;
        }
    }

    let token = candidate.unwrap_or_else(|| {
        trimmed
            .split_whitespace()
            .last()
            .unwrap_or(trimmed)
            .trim_matches('"')
            .trim_matches('\'')
            .to_string()
    });
    if token.is_empty() {
        return None;
    }

    let upper = trimmed.to_ascii_uppercase();
    let lower_tok = token.to_ascii_lowercase();
    let provider_hint = if lower_tok.starts_with("sk-ant")
        || upper.contains("ANTHROPIC")
        || trimmed.contains("api.anthropic.com")
    {
        Some("anthropic".to_string())
    } else if lower_tok.starts_with("sk-zm")
        || lower_tok.starts_with("zm-")
        || upper.contains("ZENMUX")
        || trimmed.contains("zenmux.ai")
    {
        Some("zenmux-builder".to_string())
    } else if lower_tok.starts_with("mm-")
        || upper.contains("MINIMAX")
        || trimmed.contains("minimaxi.com")
    {
        Some("minimax-cn".to_string())
    } else if lower_tok.starts_with("sk-ds")
        || upper.contains("DEEPSEEK")
        || trimmed.contains("api.deepseek.com")
    {
        Some("deepseek".to_string())
    } else if token.starts_with("AIza")
        || upper.contains("GEMINI")
        || trimmed.contains("generativelanguage.googleapis.com")
    {
        Some("gemini".to_string())
    } else if lower_tok.starts_with("sk-")
        || upper.contains("OPENAI")
        || trimmed.contains("api.openai.com")
    {
        Some("openai".to_string())
    } else {
        None
    };

    let result = IntakeParseResult {
        provider_hint,
        masked_key: mask_secret_preview(&token),
    };
    Some((result, token))
}

/// 解析 44px 页面内输入条粘贴的 API Key、`curl` 命令或 `.env` 片段（脱敏返回，绝不回显明文）。
pub fn parse_intake_input(raw: &str) -> Option<IntakeParseResult> {
    parse_intake_with_secret(raw).map(|(res, _)| res)
}

fn mask_secret_preview(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        "••••".to_string()
    } else {
        let prefix: String = chars[..4].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}…{suffix}")
    }
}

/// 无状态 44px 页面内密钥接入输入条子视图。
#[derive(IntoElement)]
struct IntakeBar {
    intake_input: Entity<InputState>,
    submit_variant: ZpButtonVariant,
    view: Entity<ModelsView>,
}

impl RenderOnce for IntakeBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let view = self.view;
        let intake_input_el = Input::new(&self.intake_input).xsmall().appearance(false);

        h_flex()
            .id("models-intake-bar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.md)
            .child(register_test_target(
                div()
                    .id("models-intake-input")
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(intake_input_el),
            ))
            .child(register_test_target(
                div().id("models-intake-submit-wrap").child(
                    ZpButton::new("models-intake-submit")
                        .with_variant(self.submit_variant)
                        .small()
                        .label("接入密钥")
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.submit_intake(window, cx);
                            });
                        }),
                ),
            ))
    }
}

/// 无状态输入条右下方浮动反馈胶囊子视图。
#[derive(IntoElement)]
struct IntakeFeedbackOverlay {
    message: String,
    tone: StatusTone,
    view: Entity<ModelsView>,
}

impl RenderOnce for IntakeFeedbackOverlay {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let view = self.view;

        let dot_color = match self.tone {
            StatusTone::Neutral => None,
            StatusTone::Live => Some(c.live),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Err => Some(c.err),
        };

        let pill = register_test_target(
            h_flex()
                .id("models-intake-feedback-pill")
                .h(tokens.height.control)
                .max_w(px_to_rems(420.0))
                .px(tokens.spacing.md)
                .rounded(tokens.radius.md)
                .bg(c.ink)
                .text_color(c.ink_inv)
                .zp_text(tokens.typography.control, &fonts)
                .shadow(tokens.shadow.overlay_shadows())
                .items_center()
                .gap(tokens.spacing.sm)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |this, cx| {
                        this.intake_feedback = None;
                        cx.notify();
                    });
                })
                .when_some(dot_color, |this, dc| {
                    this.child(
                        div()
                            .size(tokens.layout.status_dot_size)
                            .flex_shrink_0()
                            .rounded(tokens.radius.full)
                            .bg(dc),
                    )
                })
                .child(
                    OverflowTooltipText::new("models-intake-feedback-text", self.message)
                        .role(tokens.typography.control)
                        .color(c.ink_inv)
                        .flex_1(),
                ),
        );

        deferred(
            div()
                .id("models-intake-feedback-host")
                .absolute()
                .top(tokens.spacing.sm)
                .right(tokens.spacing.xl)
                .child(pill),
        )
        .with_priority(1)
    }
}

impl ModelsView {
    /// 提交 44px 页面内输入条（粘贴 API Key / `curl` / `.env`），自动加密入池或预填至抽屉添加表单。
    pub fn submit_intake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.intake_input.read(cx).value();
        let Some((parsed, secret)) = parse_intake_with_secret(raw.as_ref()) else {
            self.intake_feedback = Some((
                "请粘贴 API Key、curl 命令或 .env 配置片段".to_string(),
                StatusTone::Neutral,
            ));
            let intake_fh = self.intake_input.read(cx).focus_handle(cx);
            window.focus(&intake_fh, cx);
            cx.notify();
            return;
        };

        self.intake_input
            .update(cx, |input, cx| input.set_value("", window, cx));

        let (matched_pool, fallback_pool) = {
            let model = self.store.read(cx).model();
            let visible: Vec<PoolStatus> = model
                .visible_model_pools()
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .collect();
            let matched = parsed.provider_hint.as_deref().and_then(|hint| {
                visible.iter().find(|p| p.pool == hint).map(|p| {
                    (
                        p.plugin.clone(),
                        p.pool.clone(),
                        model.resolve_pool_display_name(&p.pool),
                    )
                })
            });
            let fallback = self
                .selected_pool
                .as_deref()
                .and_then(|sel| {
                    visible.iter().find(|p| {
                        p.pool == sel && !model.is_provider_oauth_capable(&p.plugin, &p.pool)
                    })
                })
                .or_else(|| {
                    visible
                        .iter()
                        .find(|p| !model.is_provider_oauth_capable(&p.plugin, &p.pool))
                })
                .or_else(|| visible.first())
                .map(|p| (p.plugin.clone(), p.pool.clone()));
            (matched, fallback)
        };

        if let Some((plugin_id, pool_id, label)) = matched_pool {
            let add_res = self.store.update(cx, |s, cx| {
                s.add_pool_key(&plugin_id, &pool_id, "", &secret, cx)
            });
            match add_res {
                Ok(()) => {
                    let bound_agent = self.maybe_bind_origin_agent_after_key_add(&pool_id, cx);
                    let feedback_msg = match bound_agent {
                        Some((agent_name, model_id)) => format!(
                            "已向 {label} 写入密钥 {}，并绑定 {model_id} 至 {agent_name}",
                            parsed.masked_key
                        ),
                        None => format!("已向 {label} 写入密钥 {}", parsed.masked_key),
                    };
                    self.intake_feedback = Some((feedback_msg, StatusTone::Live));
                    self.add_key_open = false;
                    self.add_key_from_unmatched_intake = false;
                    self.add_key_target_pool = None;
                    self.add_key_error = None;
                    self.trigger_local_lit("intake", cx);
                    self.selected_pool = Some(pool_id.clone());
                    self.last_open_drawer_pool = Some(pool_id.clone());
                    self.store.update(cx, |s, cx| {
                        s.set_newly_added_highlight(Some(pool_id.clone()), cx);
                        s.open_pool_in_models(&pool_id, cx);
                    });
                }
                Err(err) => {
                    self.intake_feedback = Some((err, StatusTone::Err));
                }
            }
        } else if let Some((plugin_id, pool_id)) = fallback_pool {
            // 未命中已知前缀：绝不丢失用户粘贴的明文，自动打开抽屉并预填至行内 `+ 添加密钥` + 供应商选择流
            self.key_inline_editor = None;
            self.add_key_open = true;
            self.add_key_from_unmatched_intake = true;
            self.add_key_target_pool = Some((plugin_id, pool_id.clone()));
            self.add_key_error = None;
            self.add_key_secret_input
                .update(cx, |input, cx| input.set_value(secret, window, cx));
            self.add_key_label_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.selected_pool = Some(pool_id.clone());
            self.last_open_drawer_pool = Some(pool_id.clone());
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
            self.intake_feedback = Some((
                format!(
                    "已暂存密钥 {}，请在抽屉选择供应商并确认添加",
                    parsed.masked_key
                ),
                StatusTone::Live,
            ));
            self.trigger_local_lit("intake", cx);
        } else {
            // 暂无可用供应商池：打开自定义供应商抽屉并预填首把密钥
            self.open_add_custom_provider(window, cx);
            self.custom_key_input
                .update(cx, |input, cx| input.set_value(secret, window, cx));
            self.intake_feedback = Some((
                format!("已将密钥 {} 预填至自定义供应商表单", parsed.masked_key),
                StatusTone::Live,
            ));
            self.trigger_local_lit("intake", cx);
        }
        cx.notify();
    }

    /// 双入口 Loop A：若本次添密源自工作台/能力页的某个 Agent 跳转，则自动将该供应商主模型绑定至该 Agent 并标记待同步。
    fn maybe_bind_origin_agent_after_key_add(
        &mut self,
        pool_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let origin_agent = self
            .store
            .update(cx, |s, cx| s.take_intake_origin_agent(cx))?;
        let agent_name = self
            .store
            .read(cx)
            .model()
            .find_agent(&origin_agent)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| origin_agent.clone());
        let (model_id, assigned) = self.store.update(cx, |s, cx| {
            s.assign_pool_primary_model_to_agent(pool_id, &origin_agent, cx)
        })?;
        assigned.then_some((agent_name, model_id))
    }

    /// 打开抽屉内行内 `+ 添加密钥` 折叠表单。
    pub(super) fn open_add_key_form(
        &mut self,
        plugin_id: &str,
        pool_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.key_inline_editor = None;
        self.add_key_open = true;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = Some((plugin_id.to_string(), pool_id.to_string()));
        self.add_key_error = None;
        self.add_key_secret_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.add_key_label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let fh = self.add_key_secret_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 关闭抽屉内行内 `+ 添加密钥` 表单并清空临时明文。
    pub(super) fn close_add_key_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_key_open = false;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = None;
        self.add_key_error = None;
        self.add_key_secret_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.add_key_label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 在未匹配前缀的预填添加表单中切换目标供应商（保留已粘贴密钥不丢失）。
    pub(super) fn select_add_key_target_pool(
        &mut self,
        plugin_id: &str,
        pool_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.add_key_target_pool = Some((plugin_id.to_string(), pool_id.to_string()));
        self.add_key_error = None;
        self.selected_pool = Some(pool_id.to_string());
        self.last_open_drawer_pool = Some(pool_id.to_string());
        self.store
            .update(cx, |s, cx| s.open_pool_in_models(pool_id, cx));
        cx.notify();
    }

    /// 提交抽屉内行内 `+ 添加密钥` 表单（实时下发 `AddPoolKey` 并联动双入口 Agent 绑定）。
    pub(super) fn submit_add_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.add_key_target_pool.clone().or_else(|| {
            let model = self.store.read(cx).model();
            let pool_id = model.models_drawer_pool.as_deref()?;
            let pool = model.find_pool_or_virtual(pool_id)?;
            Some((pool.plugin, pool.pool))
        });
        let Some((plugin_id, pool_id)) = target else {
            self.add_key_error = Some("请选择目标供应商".to_string());
            cx.notify();
            return;
        };

        let secret = self.add_key_secret_input.read(cx).value().to_string();
        let label = self.add_key_label_input.read(cx).value().to_string();
        let res = self.store.update(cx, |s, cx| {
            s.add_pool_key(&plugin_id, &pool_id, &label, &secret, cx)
        });
        match res {
            Ok(()) => {
                let _ = self.maybe_bind_origin_agent_after_key_add(&pool_id, cx);
                self.add_key_open = false;
                self.add_key_from_unmatched_intake = false;
                self.add_key_target_pool = None;
                self.add_key_error = None;
                self.add_key_secret_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.add_key_label_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.store.update(cx, |s, cx| {
                    s.set_newly_added_highlight(Some(pool_id.clone()), cx);
                });
                window.focus(&self.focus_handle, cx);
            }
            Err(err) => {
                self.add_key_error = Some(err);
            }
        }
        cx.notify();
    }

    pub(super) fn render_intake_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_intake_input = !self.intake_input.read(cx).value().trim().is_empty();
        let any_drawer_open = self.store.read(cx).model().has_any_right_drawer_open();
        let submit_variant = if has_intake_input && !any_drawer_open {
            ZpButtonVariant::Primary
        } else {
            ZpButtonVariant::Default
        };

        IntakeBar {
            intake_input: self.intake_input.clone(),
            submit_variant,
            view: cx.entity().clone(),
        }
    }

    /// 锚定于输入条右下方的高层级浮动反馈胶囊：零输入宽挤压、零纵向布局位移，点击或继续输入即关闭。
    pub(super) fn render_intake_feedback_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (msg, tone) = self.intake_feedback.as_ref()?;
        Some(IntakeFeedbackOverlay {
            message: msg.clone(),
            tone: *tone,
            view: cx.entity().clone(),
        })
    }
}
