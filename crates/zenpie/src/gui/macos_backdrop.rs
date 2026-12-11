//! macOS native vibrancy (`NSVisualEffectView`) and `NSAppearance` bridge via `libobjc`
//! (zero extra crate dependencies).

#![expect(
    unsafe_code,
    reason = "macOS 玻璃透底主题（SakuraGlass / 磨砂黑曜等）需通过 libobjc 在 NSWindow 上配置 NSVisualEffectView 与 NSAppearance"
)]

use std::ffi::{CStr, c_char, c_void};

use cpui::raw_window_handle::RawWindowHandle;
use zenpie_desktop::tokens::WindowBackdrop;

const NS_WINDOW_BELOW: isize = -1;
const NS_WINDOW_STYLE_MASK_TITLED: usize = 1 << 0;
const NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW: isize = 0;
const NS_VISUAL_EFFECT_STATE_ACTIVE: isize = 1;
const NS_VISUAL_EFFECT_MATERIAL_POPOVER: isize = 6;
const NS_VISUAL_EFFECT_MATERIAL_HUD_WINDOW: isize = 13;
const NS_VISUAL_EFFECT_MATERIAL_UNDER_WINDOW_BG: isize = 21;
const NS_VIEW_WIDTH_HEIGHT_SIZABLE: usize = 2 | 16;
const BACKDROP_VIEW_ID: &CStr = c"ZenPieBackdropEffectView";

#[repr(C)]
#[derive(Clone, Copy)]
struct NsPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NsSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NsRect {
    origin: NsPoint,
    size: NsSize,
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
}

#[inline]
unsafe fn sel(name: &CStr) -> *mut c_void {
    unsafe { sel_registerName(name.as_ptr()) }
}

#[inline]
unsafe fn msg_id(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_id_ptr(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: *const c_void,
) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
unsafe fn msg_id_usize(receiver: *mut c_void, selector: *mut c_void, arg: usize) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
unsafe fn msg_id_rect(receiver: *mut c_void, selector: *mut c_void, rect: NsRect) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, NsRect) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, rect) }
}

#[inline]
unsafe fn msg_void(receiver: *mut c_void, selector: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) };
}

#[inline]
unsafe fn msg_rect(receiver: *mut c_void, selector: *mut c_void) -> NsRect {
    #[cfg(target_arch = "x86_64")]
    {
        let mut out = NsRect {
            origin: NsPoint { x: 0.0, y: 0.0 },
            size: NsSize {
                width: 0.0,
                height: 0.0,
            },
        };
        let f: unsafe extern "C" fn(*mut NsRect, *mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend_stret as *const ()) };
        unsafe { f(&raw mut out, receiver, selector) };
        out
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> NsRect =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector) }
    }
}

#[inline]
unsafe fn msg_void_f64(receiver: *mut c_void, selector: *mut c_void, arg: f64) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, f64) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
unsafe fn msg_usize(receiver: *mut c_void, selector: *mut c_void) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_bool_ptr(receiver: *mut c_void, selector: *mut c_void, arg: *const c_void) -> bool {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) != 0 }
}

#[inline]
unsafe fn msg_void_bool(receiver: *mut c_void, selector: *mut c_void, arg: bool) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i8) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, i8::from(arg)) };
}

#[inline]
unsafe fn msg_void_ptr(receiver: *mut c_void, selector: *mut c_void, arg: *const c_void) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
unsafe fn msg_void_isize(receiver: *mut c_void, selector: *mut c_void, arg: isize) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
unsafe fn msg_void_usize(receiver: *mut c_void, selector: *mut c_void, arg: usize) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
unsafe fn msg_void_rect(receiver: *mut c_void, selector: *mut c_void, rect: NsRect) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, NsRect) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, rect) };
}

#[inline]
unsafe fn msg_add_subview_positioned(
    parent: *mut c_void,
    subview: *mut c_void,
    place: isize,
    other: *const c_void,
) {
    let selector = unsafe { sel(c"addSubview:positioned:relativeTo:") };
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, isize, *const c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(parent, selector, subview, place, other) };
}

unsafe fn ns_string(cstr: &CStr) -> *mut c_void {
    let cls = unsafe { objc_getClass(c"NSString".as_ptr()) };
    if cls.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { msg_id_ptr(cls, sel(c"stringWithUTF8String:"), cstr.as_ptr().cast()) }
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

/// Apply macOS `NSVisualEffectView` vibrancy and window appearance to a CPUI AppKit window.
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

        // Sync Aqua / DarkAqua appearance on the NSWindow.
        let appearance_cls = objc_getClass(c"NSAppearance".as_ptr());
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
        // CPUI renders into a raw `CALayer` sublayer directly on `contentView.layer`.
        // Adding `NSVisualEffectView` as a subview of `contentView` makes AppKit place its
        // backing layer ABOVE CPUI's raw sublayer (occluding the entire window into a blank
        // frosted/white sheet) and intercepts `contentView` hit-testing.
        // Instead, place `NSVisualEffectView` in `contentView.superview` (`NSThemeFrame` for
        // titled windows, `NSNextStepFrame` for borderless popups) positioned strictly below
        // `contentView` so CPUI composites on top of the native vibrancy surface.
        let host_view = msg_id(content_view, sel(c"superview"));
        if host_view.is_null() {
            return;
        }
        let style_mask = msg_usize(ns_window, sel(c"styleMask"));
        let is_titled = (style_mask & NS_WINDOW_STYLE_MASK_TITLED) != 0;
        let id_str = ns_string(BACKDROP_VIEW_ID);
        let existing = find_backdrop_view(host_view, id_str);

        let material = match backdrop {
            WindowBackdrop::Mica | WindowBackdrop::MicaAlt => {
                Some(NS_VISUAL_EFFECT_MATERIAL_UNDER_WINDOW_BG)
            }
            WindowBackdrop::Blurred => Some(if is_dark {
                NS_VISUAL_EFFECT_MATERIAL_HUD_WINDOW
            } else {
                NS_VISUAL_EFFECT_MATERIAL_POPOVER
            }),
            WindowBackdrop::Opaque | WindowBackdrop::Transparent => None,
        };

        if let Some(mat) = material {
            let color_cls = objc_getClass(c"NSColor".as_ptr());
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
                let cls = objc_getClass(c"NSVisualEffectView".as_ptr());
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
                let color_cls = objc_getClass(c"NSColor".as_ptr());
                if !color_cls.is_null() {
                    let clear = msg_id(color_cls, sel(c"clearColor"));
                    msg_void_bool(ns_window, sel(c"setOpaque:"), false);
                    if !clear.is_null() {
                        msg_void_ptr(ns_window, sel(c"setBackgroundColor:"), clear);
                    }
                }
            } else {
                let color_cls = objc_getClass(c"NSColor".as_ptr());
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
