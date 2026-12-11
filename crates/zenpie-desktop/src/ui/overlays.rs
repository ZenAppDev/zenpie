//! Shell 浮层：右上角 3 秒自动消失悬浮 Toast、工作区切换浮层与 `Ctrl/Cmd+K` 命令面板。

mod palette;
#[cfg(test)]
mod visual_tests;
mod workspace_popover;

use cpui::{Edges, ToastPosition, Ui};

use super::{ShellView, TOAST_AUTO_DISMISS};
use crate::tokens::size;

impl ShellView {
    /// Configure CPUI's floating toast slot at top-right (below TopBar) and flush queued toasts
    /// with 3s auto-dismiss (`TOAST_AUTO_DISMISS`).
    pub(in crate::ui) fn flush_toasts(&mut self, ui: &mut Ui<'_>) {
        ui.set_toast_position(ToastPosition::TopRight);
        ui.set_toast_insets(Edges {
            top: size::TOPBAR_H,
            ..Edges::default()
        });
        for (msg, is_error) in self.pending_toasts.drain(..) {
            let toast = ui.toast(msg).duration(TOAST_AUTO_DISMISS);
            if is_error {
                let _ = toast.danger();
            } else {
                let _ = toast.success();
            }
        }
    }
}
