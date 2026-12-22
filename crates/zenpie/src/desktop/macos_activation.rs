#![expect(
    unsafe_code,
    reason = "macOS 通过 libobjc 向 NSApplication.sharedApplication 设置 Accessory/Regular activation policy 并在打开窗口时激活应用，零新增依赖"
)]

use std::ffi::{CStr, c_char, c_void};

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;
const NS_APPLICATION_ACTIVATE_IGNORE_OTHER_APPS: usize = 2;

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

unsafe fn sel(name: &CStr) -> *mut c_void {
    unsafe { sel_registerName(name.as_ptr()) }
}

unsafe fn send_id(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

unsafe fn send_bool_isize(receiver: *mut c_void, selector: *mut c_void, arg: isize) -> i8 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

unsafe fn send_bool(receiver: *mut c_void, selector: *mut c_void, arg: i8) -> i8 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i8) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

unsafe fn send_bool_selector(receiver: *mut c_void, selector: *mut c_void, arg: *mut c_void) -> i8 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

unsafe fn send_void(receiver: *mut c_void, selector: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

unsafe fn send_i32_id(receiver: *mut c_void, selector: *mut c_void, arg: i32) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

unsafe fn send_i32(receiver: *mut c_void, selector: *mut c_void) -> i32 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

unsafe fn send_void_usize(receiver: *mut c_void, selector: *mut c_void, arg: usize) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

fn shared_application() -> *mut c_void {
    unsafe {
        let cls = objc_getClass(c"NSApplication".as_ptr());
        if cls.is_null() {
            return std::ptr::null_mut();
        }
        send_id(cls, sel(c"sharedApplication"))
    }
}

fn set_activation_policy(policy: isize) {
    let _pool = AutoreleasePool::new();
    let app = shared_application();
    if !app.is_null() {
        unsafe {
            send_bool_isize(app, sel(c"setActivationPolicy:"), policy);
        }
    }
}

pub(super) fn set_accessory() {
    set_activation_policy(NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY);
}

pub(super) fn set_regular() {
    set_activation_policy(NS_APPLICATION_ACTIVATION_POLICY_REGULAR);
}

pub(super) fn activate_app() {
    let _pool = AutoreleasePool::new();
    let app = shared_application();
    if app.is_null() {
        return;
    }
    unsafe {
        let modern = sel(c"activate");
        let has_modern = send_bool_selector(app, sel(c"respondsToSelector:"), modern) != 0;
        if has_modern {
            send_void(app, modern);
        } else {
            send_bool(app, sel(c"activateIgnoringOtherApps:"), 1);
        }
    }
}

pub(super) fn frontmost_pid() -> Option<i32> {
    let _pool = AutoreleasePool::new();
    unsafe {
        let cls = objc_getClass(c"NSWorkspace".as_ptr());
        if cls.is_null() {
            return None;
        }
        let workspace = send_id(cls, sel(c"sharedWorkspace"));
        if workspace.is_null() {
            return None;
        }
        let app = send_id(workspace, sel(c"frontmostApplication"));
        if app.is_null() {
            return None;
        }
        Some(send_i32(app, sel(c"processIdentifier")))
    }
}

pub(super) fn activate_pid(pid: i32) {
    let _pool = AutoreleasePool::new();
    unsafe {
        let cls = objc_getClass(c"NSRunningApplication".as_ptr());
        if cls.is_null() {
            return;
        }
        let app = send_i32_id(cls, sel(c"runningApplicationWithProcessIdentifier:"), pid);
        if !app.is_null() {
            send_void_usize(
                app,
                sel(c"activateWithOptions:"),
                NS_APPLICATION_ACTIVATE_IGNORE_OTHER_APPS,
            );
        }
    }
}
