//! Live AI Tools page (`AI 工具`): Google Workspace stacked 52px tool rows, unambiguous
//! model + provider attribution, plugin-driven thinking effort selector, effective context cap
//! hints, smooth 520px preview & rollback drawer, and global `AGENTS.md` rules.

mod drawer;
mod model_picker;
mod row;
mod sheets;
#[cfg(test)]
mod tests;

use std::sync::{Arc, LazyLock, Mutex};

use gpui_kit::component::{Icon, IconName};

use model_picker::{
    ModelPickerEntry, build_model_picker_entries_with_keypools, resolve_model_entry,
};
use row::AgentRowViewFlags;
use sheets::open_agents_md_sheet;

use super::components::{
    c, dot, empty_state_card, hairline_h, mono, page_header_bar, scroll_column, section_divider,
    text, tonal_section,
};
use super::motion::state_layer_hover;
use super::state::{LiveMatrix, format_bytes};
use super::*;
use crate::agent_sync::available_agent_models_with_keypools;
use crate::plugins::PluginHost;
use crate::session::{Command, LiveAgentRow};

pub(super) static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

pub(super) const AGENTS_MD_TEMPLATE: &str = "\
# Global Agent Instructions

- Prefer concise, verifiable edits and run relevant local tests before finishing.
- Keep secrets, API keys, and tokens out of source code, logs, and commits.
- Preserve unrelated local changes in the workspace.
";

/// Unified context window presets shared with `ui/models.rs` for 1-click inline switching.
pub(super) const AGENT_CONTEXT_PRESETS: &[(&str, u64)] = &[
    ("128K", 131_072),
    ("200K", 200_000),
    ("256K", 262_144),
    ("512K", 524_288),
    ("1M", 1_048_576),
];

#[derive(Default)]
pub(super) struct AgentsUiState {
    pub(super) show_inactive: bool,
    pub(super) expanded_agent: Option<String>,
    pub(super) effort_picker_agent: Option<String>,
    pub(super) context_picker_agent: Option<String>,
    pub(super) context_resync_hint_agent: Option<String>,
}

static AGENTS_UI_STATE: LazyLock<Mutex<AgentsUiState>> =
    LazyLock::new(|| Mutex::new(AgentsUiState::default()));

pub(super) fn with_agents_ui<R>(f: impl FnOnce(&mut AgentsUiState) -> R) -> R {
    let mut guard = AGENTS_UI_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
}

fn strip_adapter_suffix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if s.eq_ignore_ascii_case("adapter") {
            return "";
        }
        let suffix_len = " adapter".len();
        if s.len() >= suffix_len
            && s.is_char_boundary(s.len() - suffix_len)
            && s[s.len() - suffix_len..].eq_ignore_ascii_case(" adapter")
        {
            s = s[..s.len() - suffix_len].trim_end();
            continue;
        }
        break;
    }
    s
}

pub(super) fn canonical_agent_id(plugin_id: &str) -> String {
    plugin_id
        .strip_prefix("agent-")
        .unwrap_or(plugin_id)
        .to_string()
}

pub(super) fn friendly_tool_name(plugin_id: &str, fallback_name: &str) -> String {
    match plugin_id.trim().to_ascii_lowercase().as_str() {
        "agent-claude" => return "Claude Code".to_string(),
        "agent-codex" => return "Codex".to_string(),
        "agent-opencode" => return "OpenCode".to_string(),
        "agent-zed" => return "Zed".to_string(),
        "agent-pi" => return "Pi".to_string(),
        "agent-dsh" => return "DSH".to_string(),
        _ => {}
    }
    let cleaned = strip_adapter_suffix(fallback_name);
    if cleaned.is_empty() {
        strip_adapter_suffix(&canonical_agent_id(plugin_id)).to_string()
    } else {
        cleaned.to_string()
    }
}

/// Split installed agent plugins into `(detected_active_rows, undetected_or_disabled_rows)`.
pub(super) fn partition_installed_agent_rows(
    rows: &[LiveAgentRow],
) -> (Vec<&LiveAgentRow>, Vec<&LiveAgentRow>) {
    let detected = rows.iter().filter(|r| r.active && r.detected).collect();
    let other = rows.iter().filter(|r| !r.active || !r.detected).collect();
    (detected, other)
}

/// Format token counts compactly (`524288 -> 512K`, `200000 -> 200K`, `1048576 -> 1M`).
pub(super) fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_048_576) {
            format!("{}M", tokens / 1_048_576)
        } else if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) && !tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_024)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

/// Format plugin-reported thinking effort token using canonical levels (`low`/`medium`/`high`/`xhigh`/`max`).
pub(super) fn effort_display_label(level: &str, has_both_off_and_none: bool) -> String {
    match level.trim().to_ascii_lowercase().as_str() {
        "off" => "off".into(),
        "none" => {
            if has_both_off_and_none {
                "none".into()
            } else {
                "off".into()
            }
        }
        "minimal" => "minimal".into(),
        "low" => "low".into(),
        "medium" => "medium".into(),
        "high" => "high".into(),
        "xhigh" => "xhigh".into(),
        "max" => "max".into(),
        other => other.to_string(),
    }
}

/// Fixed column geometry shared by every row in the detected AI Tools list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct AgentRowColumns {
    pub(super) name_w: f32,
    pub(super) model_w: f32,
    pub(super) effort_w: f32,
    pub(super) context_w: f32,
    pub(super) actions_w: f32,
    pub(super) show_effort_col: bool,
    pub(super) row_gap: f32,
}

impl AgentRowColumns {
    pub(super) const NORMAL_NAME_W: f32 = 118.0;
    pub(super) const NORMAL_MODEL_W: f32 = 204.0;
    pub(super) const NORMAL_EFFORT_W: f32 = 154.0;
    pub(super) const NORMAL_CONTEXT_W: f32 = 114.0;
    pub(super) const NORMAL_ACTIONS_W: f32 = 126.0;
    pub(super) const COMPACT_NAME_W: f32 = 100.0;
    pub(super) const COMPACT_MODEL_W: f32 = 154.0;
    pub(super) const COMPACT_EFFORT_W: f32 = 140.0;
    pub(super) const COMPACT_CONTEXT_W: f32 = 104.0;
    pub(super) const COMPACT_ACTIONS_W: f32 = 122.0;

    pub(super) fn compute(drawer_open: bool, any_row_has_effort: bool) -> Self {
        if drawer_open {
            Self {
                name_w: Self::COMPACT_NAME_W,
                model_w: Self::COMPACT_MODEL_W,
                effort_w: if any_row_has_effort {
                    Self::COMPACT_EFFORT_W
                } else {
                    0.0
                },
                context_w: Self::COMPACT_CONTEXT_W,
                actions_w: Self::COMPACT_ACTIONS_W,
                show_effort_col: any_row_has_effort,
                row_gap: 8.0,
            }
        } else {
            Self {
                name_w: Self::NORMAL_NAME_W,
                model_w: Self::NORMAL_MODEL_W,
                effort_w: if any_row_has_effort {
                    Self::NORMAL_EFFORT_W
                } else {
                    0.0
                },
                context_w: Self::NORMAL_CONTEXT_W,
                actions_w: Self::NORMAL_ACTIONS_W,
                show_effort_col: any_row_has_effort,
                row_gap: 8.0,
            }
        }
    }

    #[cfg(test)]
    pub(super) fn model_col_x(self) -> f32 {
        self.name_w + self.row_gap
    }

    #[cfg(test)]
    pub(super) fn effort_col_x(self) -> f32 {
        self.name_w + self.row_gap + self.model_w + self.row_gap
    }

    #[cfg(test)]
    pub(super) fn context_col_x(self) -> f32 {
        if self.show_effort_col {
            self.effort_col_x() + self.effort_w + self.row_gap
        } else {
            self.model_col_x() + self.model_w + self.row_gap
        }
    }
}

impl ShellView {
    /// Live `AI 工具` page: stacked 52px tool rows, collapsible disabled-tools section,
    /// `AGENTS.md` global rules underneath, and 520px right-hand preview & rollback drawer.
    pub(super) fn live_agents(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();

        let is_local = live.active_workspace.is_local();
        let header = page_header_bar(
            p,
            "AI 工具",
            Some(if is_local {
                "统一同步各编程工具的模型、思考强度、工具集与全局规则，写入前可预览变更并自动备份"
                    .into()
            } else {
                "正在编辑远程服务器的全局规则（AGENTS.md）与各工具同步策略；本机工具文件写入已锁定"
                    .into()
            }),
            is_local.then(|| {
                Button::new("agents-redetect")
                    .label("重新检测")
                    .icon(IconName::RefreshCw)
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RedetectAgents);
                            live.message = Some("正在重新检测本机 AI 工具…".into());
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }),
        );

        let (gateway_default_model, _) = available_agent_models_with_keypools(
            &live.router_settings,
            &live.provider_models,
            Some(live.keypools.as_slice()),
        );
        let drawer_open = live.agent_preview.is_some();

        let (detected_rows, inactive_rows) = partition_installed_agent_rows(&live.agent_rows);

        if let Some(target_pid) = live.pending_focus_agent.clone() {
            let in_inactive = inactive_rows.iter().any(|r| r.plugin_id == target_pid);
            with_agents_ui(|s| {
                s.expanded_agent = Some(target_pid.clone());
                s.effort_picker_agent = None;
                s.context_picker_agent = None;
                if in_inactive {
                    s.show_inactive = true;
                }
            });
            let shell = cx.entity();
            cx.defer(move |cx| {
                shell.update(cx, |this, cx| {
                    if let Some(live) = &mut this.live {
                        live.pending_focus_agent = None;
                    }
                    cx.notify();
                });
            });
        }
        if live.pending_open_agents_md {
            let shell = cx.entity();
            cx.defer(move |cx| {
                let should_open = shell.update(cx, |this, _| {
                    this.live
                        .as_mut()
                        .map(|live| std::mem::take(&mut live.pending_open_agents_md))
                        .unwrap_or(false)
                });
                if should_open && let Some(win) = cx.active_window() {
                    let params = {
                        let s = shell.read(cx);
                        s.live.as_ref().map(|live| {
                            let rules = &live.global_rules;
                            let path_display = if rules.path.as_os_str().is_empty() {
                                "~/.zenpie/config/AGENTS.md".to_string()
                            } else {
                                rules.path.display().to_string()
                            };
                            (
                                live.tx.clone(),
                                path_display,
                                rules.content.clone(),
                                s.reduce_motion(),
                            )
                        })
                    };
                    if let Some((tx, path_display, content, reduce_motion)) = params {
                        let _ = win.update(cx, |_, window, cx| {
                            open_agents_md_sheet(
                                window,
                                cx,
                                tx,
                                path_display,
                                content,
                                reduce_motion,
                            );
                        });
                    }
                }
            });
        }

        let (
            show_inactive,
            expanded_agent,
            effort_picker_agent,
            context_picker_agent,
            context_resync_hint_agent,
        ) = with_agents_ui(|s| {
            (
                s.show_inactive,
                s.expanded_agent.clone(),
                s.effort_picker_agent.clone(),
                s.context_picker_agent.clone(),
                s.context_resync_hint_agent.clone(),
            )
        });

        let mut list = scroll_column("live-agents-scroll").gap(px(16.));

        if detected_rows.is_empty() {
            let (empty_title, empty_desc) = if inactive_rows.is_empty() {
                (
                    "还没有已检测到的 AI 工具",
                    "前往插件管理安装所需 AI 工具接入插件，即可一键同步配置。",
                )
            } else {
                (
                    "本机暂未检测到已启用的 AI 工具",
                    "已安装的接入插件未在本机找到对应程序或处于停用状态；安装后可点击右上角「重新检测」。",
                )
            };
            list = list.child(empty_state_card(
                p,
                IconName::Bot,
                empty_title,
                empty_desc,
                Some(
                    Button::new("agents-go-plugins")
                        .label("前往插件市场")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_plugins(
                                PluginSection::Marketplace,
                                PluginCategory::Agent,
                                cx,
                            );
                        }))
                        .into_any_element(),
                ),
            ));
        } else {
            let row_entries: Vec<Vec<ModelPickerEntry>> = detected_rows
                .iter()
                .map(|row| {
                    let agent_id = canonical_agent_id(&row.plugin_id);
                    build_model_picker_entries_with_keypools(
                        &live.detailed_models,
                        &live.provider_models,
                        &live.router_settings,
                        &live.model_policy,
                        &agent_id,
                        Some(live.keypools.as_slice()),
                    )
                })
                .collect();
            let any_row_has_effort =
                detected_rows
                    .iter()
                    .zip(row_entries.iter())
                    .any(|(row, entries)| {
                        let eff = row
                            .policy
                            .default_model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or(gateway_default_model.as_deref());
                        eff.and_then(|mid| resolve_model_entry(mid, entries))
                            .is_some_and(|e| !e.reasoning_efforts.is_empty())
                    });
            let cols = AgentRowColumns::compute(drawer_open, any_row_has_effort);

            let mut tools_section = tonal_section(p).flex_shrink_0().overflow_hidden();
            for (idx, (row, entries)) in detected_rows.iter().zip(row_entries).enumerate() {
                if idx > 0 {
                    tools_section = tools_section.child(hairline_h(p));
                }
                let flags = AgentRowViewFlags {
                    cols,
                    gateway_default_model: gateway_default_model.as_deref(),
                    is_expanded: expanded_agent.as_deref() == Some(row.plugin_id.as_str()),
                    is_effort_open: effort_picker_agent.as_deref() == Some(row.plugin_id.as_str()),
                    is_context_open: context_picker_agent.as_deref()
                        == Some(row.plugin_id.as_str()),
                    is_resync_hint: context_resync_hint_agent.as_deref()
                        == Some(row.plugin_id.as_str()),
                };
                tools_section =
                    tools_section.child(self.agent_stacked_row(live, row, entries, flags, cx));
            }
            list = list.child(tools_section);
        }

        if !inactive_rows.is_empty() {
            let hover_bg = state_layer_hover(p, false);
            let mut folded = tonal_section(p).flex_shrink_0().overflow_hidden().child(
                div()
                    .id("agents-toggle-inactive")
                    .debug_selector(|| "agents-toggle-inactive".to_string())
                    .h(px(46.))
                    .px(px(18.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(if show_inactive {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(14.))
                                .text_color(c(p.text_secondary)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!("未检测到或已停用（{}）", inactive_rows.len()),
                            )),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_tertiary(),
                        if show_inactive { "收起" } else { "展开" },
                    ))
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        with_agents_ui(|s| s.show_inactive = !s.show_inactive);
                        cx.notify();
                    })),
            );

            if show_inactive {
                let inactive_cols = AgentRowColumns::compute(drawer_open, false);
                for (idx, row) in inactive_rows.into_iter().enumerate() {
                    let pid = row.plugin_id.clone();
                    let display = friendly_tool_name(&row.plugin_id, &row.name);
                    let status_badge = match (row.detected, row.active) {
                        (false, true) => "本机未安装",
                        (false, false) => "本机未安装 · 已停用",
                        (true, false) => "已停用",
                        (true, true) => "已启用",
                    };
                    let trailing: AnyElement = if !row.active {
                        Button::new(SharedString::from(format!("agent-enable-{pid}")))
                            .label("启用")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SetPluginEnabled {
                                        id: pid.clone(),
                                        host: PluginHost::Local,
                                        enabled: true,
                                    });
                                    live.message = Some("正在启用工具接入…".into());
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        text(
                            type_scale::SUB,
                            p.text_tertiary(),
                            "安装该工具后点击「重新检测」",
                        )
                        .whitespace_nowrap()
                        .into_any_element()
                    };
                    folded = folded.child(hairline_h(p)).child(
                        div()
                            .h(px(52.))
                            .px(px(18.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(inactive_cols.row_gap))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .w(px(inactive_cols.name_w))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(10.))
                                            .child(dot(p, Status::Idle))
                                            .child(
                                                text(type_scale::BODY, p.text_primary, display)
                                                    .flex_1()
                                                    .min_w_0()
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis(),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded_full()
                                            .bg(c(p.surface_container_high()))
                                            .child(text(
                                                type_scale::SUB,
                                                p.text_secondary,
                                                status_badge,
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("agent-inactive-actions-{idx}"))
                                    .w(px(210.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .child(trailing),
                            ),
                    );
                }
            }

            list = list.child(folded);
        }

        list = list
            .child(section_divider(p))
            .child(self.global_rules_section(live, cx));

        let main = self
            .padded()
            .flex_1()
            .min_w_0()
            .gap(px(16.))
            .child(header)
            .child(list);

        let drawer = live
            .agent_preview
            .as_ref()
            .map(|(pid, preview)| self.agent_preview_drawer(live, pid, preview, cx));

        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(drawer, |wrap, d| wrap.child(d))
            .into_any_element()
    }

    /// Clean `全局规则 (AGENTS.md)` tonal section directly underneath the AI tools list.
    fn global_rules_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let rules = &live.global_rules;
        let has_content = rules.exists && !rules.content.trim().is_empty();
        let path_display = if rules.path.as_os_str().is_empty() {
            "~/.zenpie/config/AGENTS.md".to_string()
        } else {
            rules.path.display().to_string()
        };
        let sync_enabled = live
            .sync
            .as_ref()
            .is_some_and(|s| s.enabled && s.config.sync_agents_md);

        let status_summary = if has_content {
            format!(
                "已配置 · {} · {}",
                format_bytes(rules.bytes as u64),
                if sync_enabled {
                    "已开启多设备同步"
                } else if live.active_workspace.is_local() {
                    "仅保存在本机"
                } else {
                    "保存在当前远程服务器"
                }
            )
        } else if rules.exists {
            "文件为空 · 点击右侧开始编写".to_string()
        } else {
            "尚未创建 · 编写后可同步给所有已选 AI 工具".to_string()
        };

        let tx_edit = live.tx.clone();
        let initial_content = rules.content.clone();
        let path_for_sheet = path_display.clone();
        let reduce_motion = self.reduce_motion();

        let preview_lines: Vec<&str> = rules
            .content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(4)
            .collect();
        let total_non_empty = rules
            .content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();

        let mut section = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::GROUP,
                                p.text_primary,
                                "全局规则 (AGENTS.md)",
                            ))
                            .child(text(type_scale::SUB, p.text_secondary, status_summary)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("agents-rules-goto-sync")
                                    .label("多设备同步")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.goto(PageId::Settings(SettingsSection::Sync));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("agents-edit-global-rules")
                                    .label(if has_content {
                                        "编辑规则"
                                    } else {
                                        "创建规则"
                                    })
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |_, _, window, cx| {
                                        open_agents_md_sheet(
                                            window,
                                            cx,
                                            tx_edit.clone(),
                                            path_for_sheet.clone(),
                                            initial_content.clone(),
                                            reduce_motion,
                                        );
                                    })),
                            ),
                    ),
            )
            .child(mono(p.text_tertiary(), path_display, cx));

        if preview_lines.is_empty() {
            section = section.child(text(
                type_scale::SUB,
                p.text_secondary,
                "在这里写下所有 AI 工具通用的协作习惯与约束，同步时会自动写入各工具的规则文件。",
            ));
        } else {
            let mut preview_box = div()
                .p(px(12.))
                .rounded(px(8.))
                .bg(c(p.surface_container_high()))
                .flex()
                .flex_col()
                .gap(px(2.));
            for line in preview_lines {
                preview_box = preview_box.child(
                    mono(p.text_primary, line.to_string(), cx)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                );
            }
            if total_non_empty > 4 {
                preview_box = preview_box.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("共 {total_non_empty} 行规则，点击「编辑规则」查看完整内容"),
                ));
            }
            section = section.child(preview_box);
        }

        section
    }

    /// Navigate to `PageId::Agents` and expand/focus a specific agent tool (used by tray jumps).
    pub fn navigate_to_agent(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.pending_focus_agent = Some(plugin_id);
        }
        self.navigate_to(PageId::Agents, cx);
    }

    /// Open the global `AGENTS.md` editor sheet directly from any page (e.g. Sync settings jump).
    pub(super) fn open_global_rules_editor(&self, window: &mut Window, cx: &mut App) {
        let Some(live) = &self.live else { return };
        let rules = &live.global_rules;
        let path_display = if rules.path.as_os_str().is_empty() {
            "~/.zenpie/config/AGENTS.md".to_string()
        } else {
            rules.path.display().to_string()
        };
        open_agents_md_sheet(
            window,
            cx,
            live.tx.clone(),
            path_display,
            rules.content.clone(),
            self.reduce_motion(),
        );
    }
}
