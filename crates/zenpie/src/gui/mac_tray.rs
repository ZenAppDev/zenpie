#![expect(
    unsafe_code,
    reason = "macOS 菜单栏系统托盘经零新增依赖的 Objective-C Runtime 与 CoreGraphics FFI 调用 AppKit NSStatusBar，并安全通过通道回传动作至 GPUI 主循环"
)]

use std::ffi::{CString, c_char, c_void};
use std::ptr::null_mut;
use std::sync::{Mutex, Once, OnceLock};

use tokio::sync::mpsc::UnboundedSender;

use super::TrayAction;

#[repr(C)]
#[derive(Clone, Copy)]
struct NSSize {
    width: f64,
    height: f64,
}

const NS_VARIABLE_STATUS_ITEM_LENGTH: f64 = -1.0;
const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;

static TRAY_SENDER: OnceLock<Mutex<Option<UnboundedSender<TrayAction>>>> = OnceLock::new();
static REGISTER_TARGET_CLASS: Once = Once::new();

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_allocateClassPair(
        superclass: *mut c_void,
        name: *const c_char,
        extra_bytes: usize,
    ) -> *mut c_void;
    fn objc_registerClassPair(cls: *mut c_void);
    fn class_addMethod(
        cls: *mut c_void,
        name: *mut c_void,
        imp: *const c_void,
        types: *const c_char,
    ) -> i8;
    fn objc_msgSend();
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextSetRGBFillColor(ctx: *mut c_void, r: f64, g: f64, b: f64, a: f64);
    fn CGContextBeginPath(ctx: *mut c_void);
    fn CGContextMoveToPoint(ctx: *mut c_void, x: f64, y: f64);
    fn CGContextAddLineToPoint(ctx: *mut c_void, x: f64, y: f64);
    fn CGContextAddCurveToPoint(
        ctx: *mut c_void,
        cp1x: f64,
        cp1y: f64,
        cp2x: f64,
        cp2y: f64,
        x: f64,
        y: f64,
    );
    fn CGContextClosePath(ctx: *mut c_void);
    fn CGContextFillPath(ctx: *mut c_void);
    fn CGBitmapContextCreateImage(ctx: *mut c_void) -> *mut c_void;
    fn CGContextRelease(ctx: *mut c_void);
    fn CGImageRelease(image: *mut c_void);
}

fn send_action(action: TrayAction) {
    if let Some(lock) = TRAY_SENDER.get()
        && let Ok(guard) = lock.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(action);
    }
}

unsafe extern "C" fn on_show_window(_this: *mut c_void, _cmd: *mut c_void, _sender: *mut c_void) {
    send_action(TrayAction::ShowMainWindow);
}

unsafe extern "C" fn on_quit(_this: *mut c_void, _cmd: *mut c_void, _sender: *mut c_void) {
    send_action(TrayAction::Quit);
}

unsafe fn cls(name: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(name) else {
        return null_mut();
    };
    unsafe { objc_getClass(cstr.as_ptr()) }
}

unsafe fn sel(name: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(name) else {
        return null_mut();
    };
    unsafe { sel_registerName(cstr.as_ptr()) }
}

unsafe fn msg0_ptr(obj: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) }
}

unsafe fn msg0_void(obj: *mut c_void, selector: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) };
}

unsafe fn msg1_ptr(obj: *mut c_void, selector: *mut c_void, a1: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector, a1) }
}

unsafe fn msg1_void(obj: *mut c_void, selector: *mut c_void, a1: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector, a1) };
}

unsafe fn msg1_f64_ptr(obj: *mut c_void, selector: *mut c_void, a1: f64) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, f64) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector, a1) }
}

unsafe fn msg1_bool_void(obj: *mut c_void, selector: *mut c_void, a1: i8) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i8) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector, a1) };
}

unsafe fn ns_string(text: &str) -> *mut c_void {
    let ns_str_cls = unsafe { cls("NSString") };
    if ns_str_cls.is_null() {
        return null_mut();
    }
    let Ok(cstr) = CString::new(text) else {
        return null_mut();
    };
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(ns_str_cls, sel("stringWithUTF8String:"), cstr.as_ptr()) }
}

unsafe fn make_menu_item(title: &str, action_sel: *mut c_void, target: *mut c_void) -> *mut c_void {
    let item_cls = unsafe { cls("NSMenuItem") };
    if item_cls.is_null() {
        return null_mut();
    }
    let alloc = unsafe { msg0_ptr(item_cls, sel("alloc")) };
    if alloc.is_null() {
        return null_mut();
    }
    let ns_title = unsafe { ns_string(title) };
    let empty = unsafe { ns_string("") };
    let init_fn: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let item = unsafe {
        init_fn(
            alloc,
            sel("initWithTitle:action:keyEquivalent:"),
            ns_title,
            action_sel,
            empty,
        )
    };
    if !item.is_null() {
        unsafe { msg1_void(item, sel("setTarget:"), target) };
    }
    item
}

/// 以 CoreGraphics 绘制 36×36（@2x 18pt）单色透明模板 `NSImage`，严格复刻官方 `zenpie-symbol-mono-ink.svg` 双路径。
unsafe fn create_template_brand_image() -> *mut c_void {
    let color_space = unsafe { CGColorSpaceCreateDeviceRGB() };
    if color_space.is_null() {
        return null_mut();
    }
    let dim = 36usize;
    let ctx = unsafe {
        CGBitmapContextCreate(
            null_mut(),
            dim,
            dim,
            8,
            dim * 4,
            color_space,
            K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
        )
    };
    unsafe { CGColorSpaceRelease(color_space) };
    if ctx.is_null() {
        return null_mut();
    }

    let canvas = dim as f64;
    let scale = 30.0_f64 / 246.05_f64;
    let tx = (canvas - 226.0 * scale) * 0.5;
    let ty = (canvas - 246.05 * scale) * 0.5;
    let pt = |x: f64, y: f64| -> (f64, f64) {
        let sx = x - 15.0;
        let sy = y - 5.35;
        (tx + sx * scale, canvas - (ty + sy * scale))
    };

    unsafe {
        CGContextSetRGBFillColor(ctx, 0.0, 0.0, 0.0, 1.0);

        // 上半几何面片
        CGContextBeginPath(ctx);
        let (x, y) = pt(34.18, 63.91);
        CGContextMoveToPoint(ctx, x, y);
        let (x, y) = pt(114.0, 23.99);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(120.94, 20.52);
        let (c2x, c2y) = pt(129.09, 20.47);
        let (x, y) = pt(136.07, 23.85);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(214.84, 61.98);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(221.49, 65.2);
        let (c2x, c2y) = pt(225.0, 70.8);
        let (x, y) = pt(225.0, 78.18);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(225.0, 156.67);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(225.0, 166.8);
        let (c2x, c2y) = pt(218.57, 171.65);
        let (x, y) = pt(211.75, 169.19);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(142.05, 144.1);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(140.65, 143.59);
        let (c2x, c2y) = pt(140.27, 141.79);
        let (x, y) = pt(141.35, 140.77);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(169.67, 113.79);
        CGContextAddLineToPoint(ctx, x, y);
        let (x, y) = pt(34.36, 66.67);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(33.1, 66.23);
        let (c2x, c2y) = pt(32.99, 64.5);
        let (x, y) = pt(34.18, 63.91);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        CGContextClosePath(ctx);
        CGContextFillPath(ctx);

        // 下半几何面片
        CGContextBeginPath(ctx);
        let (x, y) = pt(37.95, 136.71);
        CGContextMoveToPoint(ctx, x, y);
        let (x, y) = pt(97.65, 111.0);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(99.93, 110.01);
        let (c2x, c2y) = pt(101.8, 109.84);
        let (x, y) = pt(103.5, 110.26);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(113.57, 112.77);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(116.94, 113.61);
        let (c2x, c2y) = pt(118.45, 117.54);
        let (x, y) = pt(116.51, 120.42);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(89.75, 160.09);
        CGContextAddLineToPoint(ctx, x, y);
        let (x, y) = pt(190.37, 197.51);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(191.97, 198.1);
        let (c2x, c2y) = pt(192.13, 200.31);
        let (x, y) = pt(190.64, 201.13);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(134.87, 231.92);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(127.2, 236.15);
        let (c2x, c2y) = pt(118.0, 236.55);
        let (x, y) = pt(109.99, 233.0);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(40.58, 202.24);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(34.44, 199.53);
        let (c2x, c2y) = pt(31.0, 194.23);
        let (x, y) = pt(31.0, 187.52);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        let (x, y) = pt(31.0, 147.27);
        CGContextAddLineToPoint(ctx, x, y);
        let (c1x, c1y) = pt(31.0, 142.43);
        let (c2x, c2y) = pt(33.51, 138.62);
        let (x, y) = pt(37.95, 136.71);
        CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
        CGContextClosePath(ctx);
        CGContextFillPath(ctx);
    }

    let cg_image = unsafe { CGBitmapContextCreateImage(ctx) };
    unsafe { CGContextRelease(ctx) };
    if cg_image.is_null() {
        return null_mut();
    }

    let ns_image_cls = unsafe { cls("NSImage") };
    if ns_image_cls.is_null() {
        unsafe { CGImageRelease(cg_image) };
        return null_mut();
    }
    let alloc = unsafe { msg0_ptr(ns_image_cls, sel("alloc")) };
    if alloc.is_null() {
        unsafe { CGImageRelease(cg_image) };
        return null_mut();
    }
    let init_fn: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        NSSize,
    ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let ns_image = unsafe {
        init_fn(
            alloc,
            sel("initWithCGImage:size:"),
            cg_image,
            NSSize {
                width: 18.0,
                height: 18.0,
            },
        )
    };
    unsafe { CGImageRelease(cg_image) };
    if !ns_image.is_null() {
        unsafe { msg1_bool_void(ns_image, sel("setTemplate:"), 1) };
    }
    ns_image
}

unsafe fn ensure_target_class() -> *mut c_void {
    REGISTER_TARGET_CLASS.call_once(|| {
        let ns_object = unsafe { cls("NSObject") };
        if ns_object.is_null() {
            return;
        }
        let Ok(class_name) = CString::new("ZenPieMacTrayTarget") else {
            return;
        };
        let target_cls = unsafe { objc_allocateClassPair(ns_object, class_name.as_ptr(), 0) };
        if target_cls.is_null() {
            return;
        }
        if let Ok(sig) = CString::new("v@:@") {
            unsafe {
                class_addMethod(
                    target_cls,
                    sel("onShowWindow:"),
                    on_show_window as *const c_void,
                    sig.as_ptr(),
                );
                class_addMethod(
                    target_cls,
                    sel("onQuit:"),
                    on_quit as *const c_void,
                    sig.as_ptr(),
                );
            }
        }
        unsafe { objc_registerClassPair(target_cls) };
    });
    unsafe { cls("ZenPieMacTrayTarget") }
}

pub(crate) struct MacTray {
    status_item: *mut c_void,
    menu: *mut c_void,
    target: *mut c_void,
}

impl MacTray {
    /// 在 macOS 菜单栏安装单色模板状态图标及右键/左键下拉菜单。无头或不可用时安全返回 `None`。
    pub(crate) fn install(tx: UnboundedSender<TrayAction>) -> Option<Self> {
        let sender_slot = TRAY_SENDER.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = sender_slot.lock() {
            *guard = Some(tx);
        }

        unsafe {
            let pool_cls = cls("NSAutoreleasePool");
            let pool = if !pool_cls.is_null() {
                let a = msg0_ptr(pool_cls, sel("alloc"));
                if !a.is_null() {
                    msg0_ptr(a, sel("init"))
                } else {
                    null_mut()
                }
            } else {
                null_mut()
            };

            let result = (|| -> Option<Self> {
                let bar_cls = cls("NSStatusBar");
                if bar_cls.is_null() {
                    return None;
                }
                let bar = msg0_ptr(bar_cls, sel("systemStatusBar"));
                if bar.is_null() {
                    return None;
                }
                let item = msg1_f64_ptr(
                    bar,
                    sel("statusItemWithLength:"),
                    NS_VARIABLE_STATUS_ITEM_LENGTH,
                );
                if item.is_null() {
                    return None;
                }
                let button = msg0_ptr(item, sel("button"));
                if button.is_null() {
                    msg1_void(bar, sel("removeStatusItem:"), item);
                    return None;
                }

                let target_cls = ensure_target_class();
                if target_cls.is_null() {
                    msg1_void(bar, sel("removeStatusItem:"), item);
                    return None;
                }
                let target_alloc = msg0_ptr(target_cls, sel("alloc"));
                let target = if target_alloc.is_null() {
                    null_mut()
                } else {
                    msg0_ptr(target_alloc, sel("init"))
                };
                if target.is_null() {
                    msg1_void(bar, sel("removeStatusItem:"), item);
                    return None;
                }

                let menu_cls = cls("NSMenu");
                let menu_alloc = if menu_cls.is_null() {
                    null_mut()
                } else {
                    msg0_ptr(menu_cls, sel("alloc"))
                };
                let menu = if menu_alloc.is_null() {
                    null_mut()
                } else {
                    msg1_ptr(menu_alloc, sel("initWithTitle:"), ns_string("ZenPie"))
                };
                if menu.is_null() {
                    msg0_void(target, sel("release"));
                    msg1_void(bar, sel("removeStatusItem:"), item);
                    return None;
                }

                let show_item = make_menu_item("显示 ZenPie 主窗口", sel("onShowWindow:"), target);
                if !show_item.is_null() {
                    msg1_void(menu, sel("addItem:"), show_item);
                    msg0_void(show_item, sel("release"));
                }
                let item_cls = cls("NSMenuItem");
                if !item_cls.is_null() {
                    let sep = msg0_ptr(item_cls, sel("separatorItem"));
                    if !sep.is_null() {
                        msg1_void(menu, sel("addItem:"), sep);
                    }
                }
                let quit_item = make_menu_item("退出 ZenPie", sel("onQuit:"), target);
                if !quit_item.is_null() {
                    msg1_void(menu, sel("addItem:"), quit_item);
                    msg0_void(quit_item, sel("release"));
                }

                let img = create_template_brand_image();
                if !img.is_null() {
                    msg1_void(button, sel("setImage:"), img);
                    msg0_void(img, sel("release"));
                } else {
                    msg1_void(button, sel("setTitle:"), ns_string("ZenPie"));
                }
                msg1_void(button, sel("setToolTip:"), ns_string("ZenPie"));
                msg1_void(item, sel("setMenu:"), menu);
                let _ = msg0_ptr(item, sel("retain"));

                Some(Self {
                    status_item: item,
                    menu,
                    target,
                })
            })();

            if !pool.is_null() {
                msg0_void(pool, sel("drain"));
            }
            result
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(lock) = TRAY_SENDER.get()
            && let Ok(mut guard) = lock.lock()
        {
            *guard = None;
        }
        if !self.status_item.is_null() {
            unsafe {
                let bar_cls = cls("NSStatusBar");
                if !bar_cls.is_null() {
                    let bar = msg0_ptr(bar_cls, sel("systemStatusBar"));
                    if !bar.is_null() {
                        msg1_void(bar, sel("removeStatusItem:"), self.status_item);
                    }
                }
                msg0_void(self.status_item, sel("release"));
            }
            self.status_item = null_mut();
        }
        if !self.menu.is_null() {
            unsafe { msg0_void(self.menu, sel("release")) };
            self.menu = null_mut();
        }
        if !self.target.is_null() {
            unsafe { msg0_void(self.target, sel("release")) };
            self.target = null_mut();
        }
    }
}

impl Drop for MacTray {
    fn drop(&mut self) {
        self.shutdown();
    }
}
