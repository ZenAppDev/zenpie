//! `520px` `Presence` 滑出式插件详情抽屉（`PluginInspectorView`）内部视图渲染。

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::*;
use zenpie_api::PluginUpdateStatus;
use zenpie_decl::{ActionSpec, DeclNode, FieldKind};

use super::decl_form::save_row;
use super::inspector::{
    INSPECTOR_SECTION_ORDER, InspectorSection, PluginInspectorView, native_settings_page,
    plugin_inspector_root,
};
use super::redact_diff::{parse_redact_diff_model, render_redact_diff_section};
use super::{friendly_plugin_status, plugin_inspector_scroll_id, plugins_scroll_column};
use crate::plugins::{PluginHost, RemoveConfirmModel, format_capability_summary};
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::components::{c, mono, status_pill, text, tonal_section};
use crate::ui::models::{select_provider_group, select_routing_section};
use crate::ui::motion::state_layer_hover;

impl PluginInspectorView {
    #[inline(never)]
    fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette;
        match &self.row.update {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !self.row.pinned => {
                let id_upd = self.row.id.clone();
                let host = self.row.host;
                Some(
                    tonal_section(&p)
                        .flex_shrink_0()
                        .p(px(12.))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(text(
                            type_scale::SUB,
                            p.text_primary,
                            format!("发现新版本 v{latest}（当前 v{}）", self.row.version),
                        ))
                        .child(
                            Button::new("inspector-update-plugin")
                                .label(format!("更新 v{latest}"))
                                .primary()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = this.tx.send(Command::PreviewUpdate {
                                        id: id_upd.clone(),
                                        host,
                                    });
                                    this.notice = Some(format!("正在准备更新 {id_upd}…"));
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                )
            }
            Some(PluginUpdateStatus::UpdateIncompatible { latest, reason, .. }) => Some(
                div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.warn_soft))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(text(
                        type_scale::SUB,
                        p.warn,
                        format!("新版 v{latest} 需升级客户端：{reason}"),
                    )))
                    .child(
                        Button::new("inspector-upgrade-app")
                            .label("升级客户端")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(shell) = this.shell.upgrade() {
                                    shell.update(cx, |shell, cx| {
                                        shell.navigate_to(
                                            PageId::Settings(SettingsSection::Storage),
                                            cx,
                                        );
                                    });
                                }
                            })),
                    )
                    .into_any_element(),
            ),
            Some(PluginUpdateStatus::LocalOnly { .. }) => {
                let switchable = self
                    .diagnostic
                    .as_ref()
                    .and_then(|d| d.switchable_source_id.clone());
                let id_sw = self.row.id.clone();
                let host = self.row.host;
                let mut bar = tonal_section(&p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(text(
                        type_scale::SUB,
                        if switchable.is_some() {
                            p.warn
                        } else {
                            p.text_secondary
                        },
                        if let Some(src) = &switchable {
                            format!(
                                "当前为本地/单仓库来源，可切换至插件来源「{src}」自动检测更新。"
                            )
                        } else {
                            "当前为仅本地开发或手动安装来源，不会自动检查远端更新。".into()
                        },
                    )));
                if switchable.is_some() {
                    bar = bar.child(
                        Button::new("inspector-switch-registry")
                            .label("切换官方源")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.tx.send(Command::SwitchPluginToRegistrySource {
                                    id: id_sw.clone(),
                                    host,
                                });
                                this.notice = Some("正在切换至已订阅插件来源…".into());
                                cx.notify();
                            })),
                    );
                }
                Some(bar.into_any_element())
            }
            Some(PluginUpdateStatus::SourceUnavailable { reason, .. }) => {
                let rep = self.diagnostic.as_ref().and_then(|d| {
                    d.replacement_id.clone().map(|id| {
                        (
                            id,
                            d.replacement_name.clone(),
                            d.replacement_source_id.clone(),
                            d.replacement_is_local,
                        )
                    })
                });
                let mut bar = div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.warn_soft))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(text(
                        type_scale::SUB,
                        p.warn,
                        if let Some((ref rep_id, ref rep_name, _, _)) = rep {
                            let lbl = rep_name
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(rep_id.as_str());
                            format!("原插件已更名或下架，建议迁移至替代插件「{lbl}」（{rep_id}）。")
                        } else {
                            format!("无法检查更新：{reason}")
                        },
                    )));
                if let Some((rep_id, rep_name, rep_src, rep_local)) = rep {
                    let lbl = rep_name
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| rep_id.clone());
                    let rep_host = if rep_local {
                        PluginHost::Local
                    } else {
                        PluginHost::Gateway
                    };
                    bar = bar.child(
                        Button::new("inspector-install-replacement")
                            .label(format!("安装 {lbl}"))
                            .primary()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.tx.send(Command::PreviewInstall {
                                    id: rep_id.clone(),
                                    source: rep_src.clone(),
                                    host: rep_host,
                                });
                                this.notice = Some(format!("正在加载替代插件 {rep_id}…"));
                                cx.notify();
                            })),
                    );
                }
                Some(bar.into_any_element())
            }
            Some(PluginUpdateStatus::Rejected { reason, .. }) => Some(
                div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.error_soft))
                    .child(text(
                        type_scale::SUB,
                        p.error,
                        format!("插件更新被拒绝：{reason}"),
                    ))
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    #[inline(never)]
    fn render_guide(&self, has_schema_fields: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette;
        let native_page = native_settings_page(&self.row.slots).filter(|nav| {
            let Some(shell) = self.shell.upgrade() else {
                return true;
            };
            let shell = shell.read(cx);
            match nav.page {
                PageId::Mcp => shell.is_mcp_enabled(),
                PageId::Skills => shell.is_skills_enabled(),
                _ => true,
            }
        });
        let guide_text = match (&native_page, &self.ui_error) {
            (_, Some(ui_err)) => Some(format!(
                "未能读取插件的设置界面（{ui_err}）。可点右上角的刷新按钮重试，或到页面底部展开「原始设置」修改。"
            )),
            (Some(nav), None) => Some(format!("日常设置请到「{}」页修改。", nav.title)),
            (None, None) if !has_schema_fields => Some(
                "这个插件没有图形化设置页。需要修改时，到页面底部展开「原始设置」。".to_string(),
            ),
            (None, None) => None,
        };
        guide_text.map(|msg| {
            let mut guide = tonal_section(&p)
                .debug_selector(|| "inspector-guide".to_string())
                .flex_shrink_0()
                .p(px(14.))
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(div().flex_1().min_w_0().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    msg,
                )));
            if let Some(nav) = native_page {
                let button = Button::new("inspector-open-native-page")
                    .label(nav.button)
                    .compact();
                let button = if has_schema_fields {
                    button.outline()
                } else {
                    button.primary()
                };
                guide = guide.child(
                    div()
                        .debug_selector(|| "inspector-open-native-page".to_string())
                        .flex_none()
                        .child(button.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(section) = nav.routing_section {
                                select_routing_section(section, cx);
                            }
                            if nav.page == PageId::Providers {
                                select_provider_group(this.row.id.clone(), cx);
                            }
                            if let Some(shell) = this.shell.upgrade() {
                                let page = nav.page.clone();
                                let focus_pid =
                                    (page == PageId::Agents).then(|| this.row.id.clone());
                                shell.update(cx, |shell, cx| {
                                    if let (Some(pid), Some(live)) = (focus_pid, &mut shell.live) {
                                        live.pending_focus_agent = Some(pid);
                                    }
                                    shell.navigate_to(page, cx);
                                });
                            }
                        }))),
                );
            }
            guide.into_any_element()
        })
    }

    #[inline(never)]
    fn render_raw_settings(
        &self,
        is_gateway: bool,
        schema_has_allow_hosts: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let mut raw_disclosure = tonal_section(&p)
            .debug_selector(|| "inspector-raw-json-section".to_string())
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .id("inspector-toggle-raw-json")
                    .debug_selector(|| "inspector-toggle-raw-json".to_string())
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Icon::new(if self.show_raw_json {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(14.))
                                .text_color(c(p.text_secondary)),
                            )
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "原始设置（开发者选项）",
                            )),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_tertiary,
                        "直接修改插件保存的原始数据",
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_raw_json = !this.show_raw_json;
                        cx.notify();
                    })),
            );

        if self.show_raw_json {
            if is_gateway
                && !schema_has_allow_hosts
                && let Some(hosts) = &self.hosts_input
            {
                raw_disclosure = raw_disclosure.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(text(type_scale::SUB, p.text_primary, "额外允许访问的域名"))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "每行填写一个允许该插件额外访问的域名，留空表示不额外放行。",
                        ))
                        .child(Textarea::new(hosts).h(px(80.))),
                );
            }
            if let (Some(mod_in), Some(set_in)) = (&self.module_input, &self.settings_input) {
                let picker = if self.show_module_picker {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().child(Input::new(mod_in)))
                        .child(
                            Button::new("inspector-load-mod")
                                .label(if self.busy && !self.busy_saving {
                                    "读取中…"
                                } else {
                                    "读取"
                                })
                                .outline()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let m = this
                                        .module_input
                                        .as_ref()
                                        .map(|i| i.read(cx).value().trim().to_string())
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| this.target_module());
                                    this.load_module(m, true, window, cx);
                                })),
                        )
                } else {
                    div().child(
                        div()
                            .id("inspector-toggle-module-picker")
                            .cursor_pointer()
                            .child(text(type_scale::SUB, p.accent_text(), "读取其他设置分组"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.show_module_picker = true;
                                cx.notify();
                            })),
                    )
                };
                let raw_blocked = self.raw_save_blocked(cx);
                raw_disclosure = raw_disclosure
                    .child(picker)
                    .child(Textarea::new(set_in).h(px(180.)))
                    .child(save_row(
                        &p,
                        raw_blocked.filter(|_| !self.busy_saving),
                        div()
                            .debug_selector(|| "inspector-save-raw".to_string())
                            .child(
                                Button::new("inspector-save-raw")
                                    .label(if self.busy && self.busy_saving {
                                        "保存中…"
                                    } else if self.busy {
                                        "读取中…"
                                    } else {
                                        "保存原始设置"
                                    })
                                    .outline()
                                    .compact()
                                    .disabled(self.busy || raw_blocked.is_some())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_raw_json(window, cx);
                                    })),
                            ),
                    ));
            }
        }
        raw_disclosure.into_any_element()
    }
}

impl Render for PluginInspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_base_inputs(window, cx);
        self.ensure_schema_inputs(window, cx);
        let target_mod = self.target_module();
        let module_changed = self.loaded_module.as_deref() != Some(target_mod.as_str());
        if self.needs_detail_load || (module_changed && !self.busy_saving) {
            self.needs_detail_load = false;
            self.load_module(target_mod, false, window, cx);
        }

        let p = self.palette;
        let (st, status_label) = friendly_plugin_status(&self.row);
        let display_name = if self.row.name.trim().is_empty() {
            self.row.id.clone()
        } else {
            self.row.name.clone()
        };
        let is_gateway = self.row.host == PluginHost::Gateway;
        let cap_rows = format_capability_summary(&self.row.capabilities);

        let schema = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .cloned();
        let has_schema_fields = schema.as_ref().is_some_and(|s| !s.fields.is_empty());
        let schema_has_allow_hosts = schema.as_ref().is_some_and(|s| {
            s.fields
                .iter()
                .any(|f| matches!(f.kind, FieldKind::AllowHosts))
        });

        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = &self.describe {
            all_actions.extend(desc.actions.iter().cloned());
            if let Some(s) = &desc.config_schema {
                for act in &s.actions {
                    if !all_actions.iter().any(|a| a.id == act.id) {
                        all_actions.push(act.clone());
                    }
                }
            }
        }
        let decl_nodes: Vec<DeclNode> = self
            .describe
            .as_ref()
            .map(|d| d.nodes.clone())
            .unwrap_or_default();

        let mut header_left = div()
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
                    .child(
                        text(type_scale::GROUP, p.text_primary, display_name)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .child(status_pill(&p, st, status_label)),
            )
            .child(
                mono(
                    p.text_secondary,
                    format!(
                        "{} · v{} · {}",
                        self.row.id,
                        self.row.version,
                        PluginCategory::slot_label(&self.row.slots)
                    ),
                    cx,
                )
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
            );
        if !self.description.trim().is_empty() {
            header_left = header_left.child(
                text(type_scale::SUB, p.text_secondary, self.description.clone())
                    .line_clamp(2)
                    .text_ellipsis(),
            );
        }

        let header = div()
            .flex_shrink_0()
            .px(px(20.))
            .py(px(16.))
            .border_b_1()
            .border_color(c(p.hairline))
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(header_left)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .debug_selector(|| "inspector-reload-ui".to_string())
                            .child(
                                Button::new("inspector-reload-ui")
                                    .icon(IconName::RefreshCw)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let _ = this
                                            .tx
                                            .send(Command::LoadPluginUi(this.row.id.clone()));
                                        let m = this.target_module();
                                        this.load_module(m, true, window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("inspector-close")
                            .debug_selector(|| "inspector-close".to_string())
                            .size(px(28.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(move |d| d.bg(state_layer_hover(&p, false)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Close)
                                    .size(px(15.))
                                    .text_color(c(p.text_secondary)),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.close_inspector(cx);
                            })),
                    ),
            );

        let mut body = plugins_scroll_column(plugin_inspector_scroll_id(&self.row.id))
            .debug_selector(|| "inspector-body".to_string())
            .px(px(20.))
            .pt(px(16.))
            .pb(px(28.))
            .gap(px(14.));

        if let Some(err) = &self.error {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.error_soft))
                    .child(text(type_scale::SUB, p.error, err.clone())),
            );
        }
        if let Some(msg) = &self.notice {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.ok_soft))
                    .child(text(type_scale::SUB, p.ok, msg.clone())),
            );
        }
        if let Some(banner) = self.render_update_banner(cx) {
            body = body.child(banner);
        }

        let mut status_block = if let Some(sv) = &self.status_view {
            Some(self.render_status_view(sv, cx))
        } else if self.ui_loading {
            Some(
                tonal_section(&p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "正在加载插件设置界面…",
                    ))
                    .into_any_element(),
            )
        } else {
            None
        };

        let mut schema_block = schema
            .as_ref()
            .filter(|s| !s.fields.is_empty())
            .map(|s| self.render_schema_form_section(s, cx));
        let mut actions_block = self.render_actions_section(all_actions, cx);
        let mut redact_diff_block = self
            .test_redact_result
            .as_ref()
            .and_then(parse_redact_diff_model)
            .map(|model| render_redact_diff_section(&p, &model, cx));
        let mut decl_nodes_block = self.render_decl_nodes_section(&decl_nodes, cx);

        let mut perm_box = tonal_section(&p)
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(6.))
            .child(text(type_scale::GROUP, p.text_primary, "已授权权限与来源"))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                format!(
                    "来源：{} · 运行环境：{}",
                    self.row.source,
                    self.row.host.label()
                ),
            ));
        if cap_rows.is_empty() {
            perm_box = perm_box.child(text(
                type_scale::SUB,
                p.text_secondary,
                "该插件未申请额外的网络或本地文件访问权限。",
            ));
        } else {
            for (k, v) in cap_rows {
                perm_box =
                    perm_box.child(text(type_scale::SUB, p.text_secondary, format!("{k}：{v}")));
            }
        }
        let mut perm_block = Some(perm_box.into_any_element());
        let mut guide_block = self.render_guide(has_schema_fields, cx);
        let mut raw_block = Some(self.render_raw_settings(is_gateway, schema_has_allow_hosts, cx));

        for &section in &INSPECTOR_SECTION_ORDER {
            let el = match section {
                InspectorSection::Status => status_block.take(),
                InspectorSection::Guide => guide_block.take(),
                InspectorSection::SchemaForm => schema_block.take(),
                InspectorSection::RawJson => raw_block.take(),
                InspectorSection::Actions => actions_block.take(),
                InspectorSection::DeclNodes => decl_nodes_block.take(),
                InspectorSection::Permissions => perm_block.take(),
            };
            if let Some(el) = el {
                body = body.child(el);
            }
            if section == InspectorSection::Actions
                && let Some(diff_el) = redact_diff_block.take()
            {
                body = body.child(diff_el);
            }
        }

        let id_reload = self.row.id.clone();
        let id_pin = self.row.id.clone();
        let id_rb = self.row.id.clone();
        let host = self.row.host;
        let pinned = self.row.pinned;
        let remove_model = RemoveConfirmModel {
            id: self.row.id.clone(),
            name: self.row.name.clone(),
            version: self.row.version.clone(),
            host,
            slots: self.row.slots.clone(),
            active: self.row.active,
        };

        let mut footer_left = div().flex().items_center().gap(px(6.));
        if self.row.active {
            footer_left = footer_left.child(
                Button::new("inspector-reload-plugin")
                    .label("重新加载")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.tx.send(Command::ReloadPlugin {
                            id: id_reload.clone(),
                            host,
                        });
                        this.notice = Some("已发送重新加载请求".into());
                        cx.notify();
                    })),
            );
        }
        footer_left = footer_left.child(
            Button::new("inspector-pin-plugin")
                .label(if pinned {
                    "解除锁定"
                } else {
                    "锁定版本"
                })
                .ghost()
                .compact()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.tx.send(Command::SetPluginPinned {
                        id: id_pin.clone(),
                        host,
                        pinned: !pinned,
                    });
                    cx.notify();
                })),
        );
        if self.row.can_rollback {
            footer_left = footer_left.child(
                Button::new("inspector-rb-plugin")
                    .label("回退版本")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.tx.send(Command::Rollback {
                            id: id_rb.clone(),
                            host,
                        });
                        cx.notify();
                    })),
            );
        }

        let footer = div()
            .flex_shrink_0()
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(footer_left)
            .child(
                Button::new("inspector-remove-plugin")
                    .label("卸载插件")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(shell) = this.shell.upgrade() {
                            shell.update(cx, |shell, cx| {
                                if let Some(live) = &mut shell.live {
                                    live.pending_remove = Some(remove_model.clone());
                                }
                                cx.notify();
                            });
                        }
                    })),
            );

        plugin_inspector_root()
            .child(header)
            .child(body)
            .child(footer)
    }
}
