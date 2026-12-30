#![expect(
    unsafe_code,
    reason = "macOS 登录项检测需要通过 Objective-C 运行时读取 NSAppleEventManager"
)]

use std::ffi::{CStr, c_char, c_void};

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

pub(super) struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    pub(super) fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

pub(super) unsafe fn class(name: &CStr) -> *mut c_void {
    unsafe { objc_getClass(name.as_ptr()) }
}

pub(super) unsafe fn sel(name: &CStr) -> *mut c_void {
    unsafe { sel_registerName(name.as_ptr()) }
}

pub(super) unsafe fn msg_id(obj: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) }
}

pub(super) unsafe fn msg_u32(obj: *mut c_void, selector: *mut c_void) -> u32 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) }
}

pub(super) unsafe fn msg_id_u32(obj: *mut c_void, selector: *mut c_void, arg: u32) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector, arg) }
}
