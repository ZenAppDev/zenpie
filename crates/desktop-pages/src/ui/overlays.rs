mod palette;
#[cfg(test)]
mod visual_tests;
mod workspace_popover;

use cpui::{Edges, ToastPosition, Ui};

use super::{ShellView, TOAST_AUTO_DISMISS};
use crate::tokens::size;

impl ShellView {
    pub(in crate::ui) fn flush_toasts(&mut self, ui: &mut Ui<'_>) {
        if let Some((text, toast_msg)) = self.pending_clipboard.take() {
            ui.copy_text(&text);
            self.push_toast(toast_msg, false);
        }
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
