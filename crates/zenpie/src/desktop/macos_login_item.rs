#![expect(
    unsafe_code,
    reason = "macOS 旧版 SMAppService 登录项以 AppleEvent keyAELaunchedAsLogInItem 启动应用时，需要路由到 --tray 而非打开主界面"
)]

use std::ffi::{c_char, c_void};

const K_AE_OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
const KEY_AE_PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
const KEY_AE_LAUNCHED_AS_LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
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

unsafe fn sel(name: &std::ffi::CStr) -> *mut c_void {
    unsafe { sel_registerName(name.as_ptr()) }
}

unsafe fn send_id(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

unsafe fn send_u32(receiver: *mut c_void, selector: *mut c_void) -> u32 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

unsafe fn send_id_u32(receiver: *mut c_void, selector: *mut c_void, arg: u32) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

pub(super) fn launched_as_login_item() -> bool {
    let _pool = AutoreleasePool::new();
    unsafe {
        let cls = objc_getClass(c"NSAppleEventManager".as_ptr());
        if cls.is_null() {
            return false;
        }
        let mgr = send_id(cls, sel(c"sharedAppleEventManager"));
        if mgr.is_null() {
            return false;
        }
        let event = send_id(mgr, sel(c"currentAppleEvent"));
        if event.is_null() {
            return false;
        }
        if send_u32(event, sel(c"eventID")) != K_AE_OPEN_APPLICATION {
            return false;
        }
        let prop = send_id_u32(event, sel(c"paramDescriptorForKeyword:"), KEY_AE_PROP_DATA);
        if prop.is_null() {
            return false;
        }
        send_u32(prop, sel(c"enumCodeValue")) == KEY_AE_LAUNCHED_AS_LOGIN_ITEM
    }
}
