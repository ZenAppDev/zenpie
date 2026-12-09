//! 桌面端空白渲染壳（旧 UI 已清理，待新版 UI/UX 系统从零实现）。

use gpui_kit::*;

/// 空白根视图：作为新版 UI/UX 系统的干净起点。
#[derive(Debug)]
pub struct BlankView;

impl Render for BlankView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child("ZenPie")
    }
}
