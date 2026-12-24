#![expect(
    unsafe_code,
    reason = "macOS 玻璃透底主题需通过 libobjc 在 NSWindow 上配置 NSVisualEffectView 与 NSAppearance"
)]

use std::ffi::{CStr, c_void};

use cpui::raw_window_handle::RawWindowHandle;
use zenpie_desktop::tokens::WindowBackdrop;

use super::macos_objc::{
    AutoreleasePool, class, msg_add_subview_positioned, msg_bool_ptr, msg_id, msg_id_ptr,
    msg_id_ptr_ptr, msg_id_rect, msg_id_usize, msg_isize, msg_rect, msg_usize, msg_void,
    msg_void_bool, msg_void_f64, msg_void_isize, msg_void_ptr, msg_void_ptr_usize, msg_void_rect,
    msg_void_usize, ns_string, sel,
};

const NS_WINDOW_BELOW: isize = -1;
const NS_WINDOW_STYLE_MASK_TITLED: usize = 1 << 0;
const NS_WINDOW_STYLE_MASK_FULL_SIZE_CONTENT_VIEW: usize = 1 << 15;
const NS_WINDOW_TOOLBAR_STYLE_UNIFIED: isize = 3;
const NS_TOOLBAR_DISPLAY_MODE_ICON_ONLY: usize = 2;
const NS_TITLEBAR_SEPARATOR_STYLE_NONE: isize = 1;
const NS_POST_ASAP: usize = 2;
const NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW: isize = 0;
const NS_VISUAL_EFFECT_STATE_ACTIVE: isize = 1;
const NS_VISUAL_EFFECT_MATERIAL_POPOVER: isize = 6;
const NS_VISUAL_EFFECT_MATERIAL_HUD_WINDOW: isize = 13;
const NS_VIEW_WIDTH_HEIGHT_SIZABLE: usize = 2 | 16;
const BACKDROP_VIEW_ID: &CStr = c"ZenPieBackdropEffectView";
const UNIFIED_TOOLBAR_ID: &CStr = c"ZenPieUnifiedTitlebar";
const VIEW_FRAME_DID_CHANGE_NOTIFICATION: &CStr = c"NSViewFrameDidChangeNotification";

unsafe fn enqueue_content_view_frame_change(content_view: *mut c_void) {
    let notif_cls = unsafe { class(c"NSNotification") };
    let queue_cls = unsafe { class(c"NSNotificationQueue") };
    let name = unsafe { ns_string(VIEW_FRAME_DID_CHANGE_NOTIFICATION) };
    if notif_cls.is_null() || queue_cls.is_null() || name.is_null() {
        return;
    }
    let notif = unsafe {
        msg_id_ptr_ptr(
            notif_cls,
            sel(c"notificationWithName:object:"),
            name,
            content_view,
        )
    };
    let queue = unsafe { msg_id(queue_cls, sel(c"defaultQueue")) };
    if !notif.is_null() && !queue.is_null() {
        unsafe {
            msg_void_ptr_usize(
                queue,
                sel(c"enqueueNotification:postingStyle:"),
                notif,
                NS_POST_ASAP,
            );
        }
    }
}

unsafe fn ensure_unified_titlebar(
    ns_window: *mut c_void,
    content_view: *mut c_void,
    style_mask: usize,
) {
    if (style_mask & NS_WINDOW_STYLE_MASK_TITLED) == 0
        || (style_mask & NS_WINDOW_STYLE_MASK_FULL_SIZE_CONTENT_VIEW) == 0
    {
        return;
    }
    let set_style_sel = unsafe { sel(c"setToolbarStyle:") };
    if !unsafe { msg_bool_ptr(ns_window, sel(c"respondsToSelector:"), set_style_sel) } {
        return;
    }

    let mut attached_toolbar = false;
    let existing = unsafe { msg_id(ns_window, sel(c"toolbar")) };
    if existing.is_null() {
        let tb_cls = unsafe { class(c"NSToolbar") };
        let tb_id = unsafe { ns_string(UNIFIED_TOOLBAR_ID) };
        if !tb_cls.is_null() && !tb_id.is_null() {
            let alloc = unsafe { msg_id(tb_cls, sel(c"alloc")) };
            if !alloc.is_null() {
                let tb = unsafe { msg_id_ptr(alloc, sel(c"initWithIdentifier:"), tb_id) };
                if !tb.is_null() {
                    unsafe {
                        msg_void_usize(
                            tb,
                            sel(c"setDisplayMode:"),
                            NS_TOOLBAR_DISPLAY_MODE_ICON_ONLY,
                        );
                        let sep_sel = sel(c"setShowsBaselineSeparator:");
                        if msg_bool_ptr(tb, sel(c"respondsToSelector:"), sep_sel) {
                            msg_void_bool(tb, sep_sel, false);
                        }
                        msg_void_ptr(ns_window, sel(c"setToolbar:"), tb);
                        let _: *mut c_void = msg_id(tb, sel(c"autorelease"));
                    }
                    attached_toolbar = true;
                }
            }
        }
    }

    let style_sel = unsafe { sel(c"toolbarStyle") };
    let needs_style = !unsafe { msg_bool_ptr(ns_window, sel(c"respondsToSelector:"), style_sel) }
        || unsafe { msg_isize(ns_window, style_sel) } != NS_WINDOW_TOOLBAR_STYLE_UNIFIED;
    if needs_style {
        unsafe {
            msg_void_isize(ns_window, set_style_sel, NS_WINDOW_TOOLBAR_STYLE_UNIFIED);
        }
    }

    let set_sep_sel = unsafe { sel(c"setTitlebarSeparatorStyle:") };
    if unsafe { msg_bool_ptr(ns_window, sel(c"respondsToSelector:"), set_sep_sel) } {
        let sep_sel = unsafe { sel(c"titlebarSeparatorStyle") };
        let needs_sep = !unsafe { msg_bool_ptr(ns_window, sel(c"respondsToSelector:"), sep_sel) }
            || unsafe { msg_isize(ns_window, sep_sel) } != NS_TITLEBAR_SEPARATOR_STYLE_NONE;
        if needs_sep {
            unsafe {
                msg_void_isize(ns_window, set_sep_sel, NS_TITLEBAR_SEPARATOR_STYLE_NONE);
            }
        }
    }

    if attached_toolbar {
        unsafe {
            msg_void(ns_window, sel(c"layoutIfNeeded"));
            enqueue_content_view_frame_change(content_view);
        }
    }
}

unsafe fn find_backdrop_view(content_view: *mut c_void, id_str: *mut c_void) -> *mut c_void {
    let subviews = unsafe { msg_id(content_view, sel(c"subviews")) };
    if subviews.is_null() {
        return std::ptr::null_mut();
    }
    let count = unsafe { msg_usize(subviews, sel(c"count")) };
    let sel_at = unsafe { sel(c"objectAtIndex:") };
    let sel_ident = unsafe { sel(c"identifier") };
    let sel_eq = unsafe { sel(c"isEqualToString:") };
    for idx in 0..count {
        let view = unsafe { msg_id_usize(subviews, sel_at, idx) };
        if view.is_null() {
            continue;
        }
        let ident = unsafe { msg_id(view, sel_ident) };
        if !ident.is_null() && unsafe { msg_bool_ptr(ident, sel_eq, id_str) } {
            return view;
        }
    }
    std::ptr::null_mut()
}

pub(super) fn apply_backdrop(handle: RawWindowHandle, backdrop: WindowBackdrop, is_dark: bool) {
    let RawWindowHandle::AppKit(appkit) = handle else {
        return;
    };
    let _pool = AutoreleasePool::new();
    let ns_view = appkit.ns_view.as_ptr();
    if ns_view.is_null() {
        return;
    }

    unsafe {
        let ns_window = msg_id(ns_view, sel(c"window"));
        if ns_window.is_null() {
            return;
        }

        let appearance_cls = class(c"NSAppearance");
        if !appearance_cls.is_null() {
            let name = ns_string(if is_dark {
                c"NSAppearanceNameDarkAqua"
            } else {
                c"NSAppearanceNameAqua"
            });
            if !name.is_null() {
                let app = msg_id_ptr(appearance_cls, sel(c"appearanceNamed:"), name);
                if !app.is_null() {
                    msg_void_ptr(ns_window, sel(c"setAppearance:"), app);
                }
            }
        }

        let content_view = msg_id(ns_window, sel(c"contentView"));
        if content_view.is_null() {
            return;
        }
        let host_view = msg_id(content_view, sel(c"superview"));
        if host_view.is_null() {
            return;
        }
        let style_mask = msg_usize(ns_window, sel(c"styleMask"));
        let is_titled = (style_mask & NS_WINDOW_STYLE_MASK_TITLED) != 0;
        ensure_unified_titlebar(ns_window, content_view, style_mask);
        let id_str = ns_string(BACKDROP_VIEW_ID);
        let existing = find_backdrop_view(host_view, id_str);

        let material = match backdrop {
            WindowBackdrop::Blurred => Some(if is_dark {
                NS_VISUAL_EFFECT_MATERIAL_HUD_WINDOW
            } else {
                NS_VISUAL_EFFECT_MATERIAL_POPOVER
            }),
            WindowBackdrop::Opaque | WindowBackdrop::Transparent => None,
        };

        if let Some(mat) = material {
            let color_cls = class(c"NSColor");
            if !color_cls.is_null() {
                let clear = msg_id(color_cls, sel(c"clearColor"));
                msg_void_bool(ns_window, sel(c"setOpaque:"), false);
                if !clear.is_null() {
                    msg_void_ptr(ns_window, sel(c"setBackgroundColor:"), clear);
                }
            }

            let bounds = msg_rect(host_view, sel(c"bounds"));
            let effect_view = if !existing.is_null() {
                existing
            } else {
                let cls = class(c"NSVisualEffectView");
                if cls.is_null() {
                    return;
                }
                let alloc = msg_id(cls, sel(c"alloc"));
                let view = msg_id_rect(alloc, sel(c"initWithFrame:"), bounds);
                if view.is_null() {
                    return;
                }
                msg_void_ptr(view, sel(c"setIdentifier:"), id_str);
                msg_void_usize(
                    view,
                    sel(c"setAutoresizingMask:"),
                    NS_VIEW_WIDTH_HEIGHT_SIZABLE,
                );
                msg_add_subview_positioned(host_view, view, NS_WINDOW_BELOW, content_view);
                let _: *mut c_void = msg_id(view, sel(c"autorelease"));
                view
            };

            msg_void_rect(effect_view, sel(c"setFrame:"), bounds);
            msg_void_isize(effect_view, sel(c"setMaterial:"), mat);
            msg_void_isize(
                effect_view,
                sel(c"setBlendingMode:"),
                NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW,
            );
            msg_void_isize(
                effect_view,
                sel(c"setState:"),
                NS_VISUAL_EFFECT_STATE_ACTIVE,
            );
            if !is_titled {
                msg_void_bool(effect_view, sel(c"setWantsLayer:"), true);
                let layer = msg_id(effect_view, sel(c"layer"));
                if !layer.is_null() {
                    let radius = if bounds.size.width >= 320.0 {
                        16.0
                    } else {
                        14.0
                    };
                    msg_void_f64(layer, sel(c"setCornerRadius:"), radius);
                    msg_void_bool(layer, sel(c"setMasksToBounds:"), true);
                }
            }
            msg_void_bool(effect_view, sel(c"setHidden:"), false);
            if is_titled {
                msg_void_bool(ns_window, sel(c"setHasShadow:"), true);
                msg_void(ns_window, sel(c"invalidateShadow"));
            }
        } else {
            if !existing.is_null() {
                msg_void_bool(existing, sel(c"setHidden:"), true);
            }
            if matches!(backdrop, WindowBackdrop::Transparent) {
                let color_cls = class(c"NSColor");
                if !color_cls.is_null() {
                    let clear = msg_id(color_cls, sel(c"clearColor"));
                    msg_void_bool(ns_window, sel(c"setOpaque:"), false);
                    if !clear.is_null() {
                        msg_void_ptr(ns_window, sel(c"setBackgroundColor:"), clear);
                    }
                }
            } else {
                let color_cls = class(c"NSColor");
                if !color_cls.is_null() {
                    let bg = msg_id(color_cls, sel(c"windowBackgroundColor"));
                    if !bg.is_null() {
                        msg_void_ptr(ns_window, sel(c"setBackgroundColor:"), bg);
                    }
                }
                msg_void_bool(ns_window, sel(c"setOpaque:"), true);
                if is_titled {
                    msg_void_bool(ns_window, sel(c"setHasShadow:"), true);
                    msg_void(ns_window, sel(c"invalidateShadow"));
                }
            }
        }
    }
}
