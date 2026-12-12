//! 插件页列表：按角色分组的分组标题、对象行与分组数据。

use super::*;

impl PluginsView {
    pub(super) fn render_group_header(
        title: &str,
        count: usize,
        status: Option<String>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        h_flex()
            .w_full()
            .h(tokens.height.group_header)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(count.to_string()),
            )
            .when_some(status, |this, text| {
                this.child(
                    div()
                        .ml_auto()
                        .text_color(c.warn_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(text),
                )
            })
    }

    /// 一行插件或核心组件：图标、名称与标识、版本、运行位置、状态位、行尾箭头。
    pub(super) fn render_item_row(&self, item: ListItem, selected: bool, cx: &App) -> AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let id = item.id();
        let status = item.status();
        let (name, version, host, slots, enabled) = match &item {
            ListItem::Installed(p) => (
                p.name.clone(),
                format!("v{}", p.version),
                p.host,
                p.slots.clone(),
                p.enabled,
            ),
            ListItem::Builtin(slot) => (
                slot_display_label(&slot.slot).to_string(),
                "内置".to_string(),
                slot.host,
                vec![slot.slot.clone()],
                true,
            ),
        };
        let icon = plugin_icon_path(&id, &slots);
        let store = self.store.clone();
        let id_click = id.clone();

        let middle = h_flex()
            .items_center()
            .gap(tokens.spacing.lg)
            .child(
                div()
                    .w(px_to_rems(64.0))
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(version),
            )
            .child(
                div()
                    .w(px_to_rems(40.0))
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(host.label()),
            );

        let trailing = h_flex()
            .items_center()
            .gap(tokens.spacing.md)
            .child(h_flex().w(px_to_rems(112.0)).justify_end().when_some(
                status,
                |this, (text, tone)| {
                    let color = match tone {
                        StatusTone::Err => c.err_fg,
                        StatusTone::Warn => c.warn_fg,
                        StatusTone::Live => c.live_fg,
                        StatusTone::Neutral => c.ink_3,
                    };
                    this.child(
                        div()
                            .whitespace_nowrap()
                            .text_color(color)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(text),
                    )
                },
            ))
            .child(
                Icon::new(IconName::ChevronRight)
                    .size(px_to_rems(13.0))
                    .text_color(c.ink_3),
            );

        ListRow::new(SharedString::from(format!("plugins-row-{id}")), name)
            .title_width(px_to_rems(240.0))
            .subtitle(id)
            .selected(selected)
            .unused(!enabled)
            .leading_icon_path(icon)
            .middle(middle)
            .trailing(trailing)
            .on_click(move |_, _, cx| {
                store.update(cx, |s, cx| s.click_plugin_row(&id_click, cx));
            })
            .into_any_element()
    }

    /// 当前分类与搜索下可见的行，顺序与列表渲染一致，供键盘 ↑↓ 使用。
    pub(super) fn visible_item_ids(&self, cx: &App) -> Vec<String> {
        let mut groups = self.installed_groups(cx);
        let needle = self.search_query.trim().to_ascii_lowercase();
        let only = self
            .filter
            .role()
            .filter(|role| groups.get(role).is_some_and(|items| !items.is_empty()));
        PluginRole::ALL
            .into_iter()
            .filter(|role| only.is_none_or(|r| r == *role))
            .flat_map(|role| groups.remove(&role).unwrap_or_default())
            .filter(|item| item.matches(&needle))
            .map(|item| item.id())
            .collect()
    }

    /// ↑↓ 移动选中行；抽屉开着时原地切换到新行。
    pub(super) fn move_plugin_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let ids = self.visible_item_ids(cx);
        if ids.is_empty() {
            return;
        }
        let drawer_id = self
            .store
            .read(cx)
            .model()
            .plugins_drawer_id()
            .map(ToString::to_string);
        let current = drawer_id.clone().or_else(|| self.keyboard_selected.clone());
        let next_ix = match current.and_then(|id| ids.iter().position(|x| *x == id)) {
            Some(ix) => (ix as isize + delta).clamp(0, ids.len() as isize - 1) as usize,
            None if delta >= 0 => 0,
            None => ids.len() - 1,
        };
        let next = ids[next_ix].clone();
        self.keyboard_selected = Some(next.clone());
        if drawer_id.is_some_and(|id| id != next) {
            self.store.update(cx, |s, cx| s.click_plugin_row(&next, cx));
        }
        cx.notify();
    }

    /// 回车打开选中行的抽屉；没有选中时打开第一行。
    pub(super) fn open_selected_plugin(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).model().plugins_drawer_id().is_some() {
            return;
        }
        let ids = self.visible_item_ids(cx);
        let target = self
            .keyboard_selected
            .clone()
            .filter(|id| ids.contains(id))
            .or_else(|| ids.first().cloned());
        if let Some(id) = target {
            self.keyboard_selected = Some(id.clone());
            self.store.update(cx, |s, cx| s.click_plugin_row(&id, cx));
        }
    }

    /// 把已安装插件与内置核心组件按作用分组。
    pub(super) fn installed_groups(&self, cx: &App) -> BTreeMap<PluginRole, Vec<ListItem>> {
        let (installed, exclusive, pipeline) = {
            let model = self.store.read(cx).model();
            (
                model.local_plugins().installed.clone(),
                model.local_plugins().exclusive_slots.clone(),
                model.effective_pipeline_status(),
            )
        };

        // 核心组件按槽位固定顺序；没有独立插件包的槽位以内置实现占一行。
        let mut groups: BTreeMap<PluginRole, Vec<ListItem>> = BTreeMap::new();
        let mut shown_core: Vec<String> = Vec::new();
        for slot in &exclusive {
            let active = slot.active_id.as_deref().unwrap_or_default();
            if let Some(p) = installed.iter().find(|p| p.id == active) {
                shown_core.push(p.id.clone());
                groups
                    .entry(PluginRole::Core)
                    .or_default()
                    .push(ListItem::Installed(Box::new(p.clone())));
            } else {
                groups
                    .entry(PluginRole::Core)
                    .or_default()
                    .push(ListItem::Builtin(slot.clone()));
            }
        }
        let pipeline_rank = |id: &str| -> usize {
            pipeline
                .middlewares
                .iter()
                .map(|m| m.plugin_id.as_str())
                .chain(pipeline.observers.iter().map(|o| o.plugin_id.as_str()))
                .position(|pid| pid == id)
                .unwrap_or(usize::MAX)
        };
        let mut rest: Vec<InstalledPluginRow> = installed
            .into_iter()
            .filter(|p| !shown_core.contains(&p.id))
            .collect();
        // 组内顺序只取决于名称或管线顺序，启用、停用都不会让行跳位（The Fixed Position Rule）。
        rest.sort_by(|a, b| {
            pipeline_rank(&a.id)
                .cmp(&pipeline_rank(&b.id))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
        });
        for p in rest {
            groups
                .entry(PluginRole::of(&p.slots))
                .or_default()
                .push(ListItem::Installed(Box::new(p)));
        }
        groups
    }

    /// 已安装视图：按作用分组平铺；`only` 不为空时只显示该组（分类 tab）。
    pub(super) fn render_installed_groups(
        &self,
        mut groups: BTreeMap<PluginRole, Vec<ListItem>>,
        only: Option<PluginRole>,
        needle: &str,
        selected: Option<&str>,
        cx: &App,
    ) -> Vec<AnyElement> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let mut out = Vec::new();
        for role in PluginRole::ALL {
            if only.is_some_and(|r| r != role) {
                continue;
            }
            let items: Vec<ListItem> = groups
                .remove(&role)
                .unwrap_or_default()
                .into_iter()
                .filter(|item| item.matches(needle))
                .collect();
            if items.is_empty() {
                continue;
            }
            let attention = items.iter().filter(|item| item.needs_attention()).count();
            out.push(
                Self::render_group_header(
                    role.label(),
                    items.len(),
                    (attention > 0).then(|| format!("待处理 {attention}")),
                    cx,
                )
                .into_any_element(),
            );
            for item in items {
                let is_selected = selected == Some(item.id().as_str());
                out.push(self.render_item_row(item, is_selected, cx));
            }
        }
        if out.is_empty() {
            out.push(
                div()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xl)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(if !needle.is_empty() {
                        "没有匹配的插件"
                    } else {
                        "这一类还没有安装插件，可以在“插件目录”里找"
                    })
                    .into_any_element(),
            );
        }
        out
    }
}
