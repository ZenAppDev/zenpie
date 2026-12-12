//! macOS 13+ native Login Item (`SMAppService.mainApp`) and `keyAELaunchedAsLogInItem` bridge.

#![expect(
    unsafe_code,
    reason = "macOS 13+ 通过 libobjc 与动态加载的 ServiceManagement.framework 调用 SMAppService.mainApp 注册系统「登录时打开」，并在启动期经 NSAppleEventManager 检测 keyAELaunchedAsLogInItem，零新增依赖且兼容 macOS 11+"
)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;

use zenpie_desktop::autostart::{
    MacOsLoginItemHooks, MacOsLoginItemRegisterResult, MacOsLoginItemStatus,
    is_inside_macos_app_bundle,
};

const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x4;

// SMAppServiceStatus (ServiceManagement/SMAppService.h)
const SM_APP_SERVICE_NOT_REGISTERED: isize = 0;
const SM_APP_SERVICE_ENABLED: isize = 1;
const SM_APP_SERVICE_REQUIRES_APPROVAL: isize = 2;
const SM_APP_SERVICE_NOT_FOUND: isize = 3;

// Service Management error codes (ServiceManagement/SMErrors.h)
const SM_ERR_INVALID_SIGNATURE: isize = 3;
const SM_ERR_TOOL_NOT_VALID: isize = 5;
const SM_ERR_JOB_NOT_FOUND: isize = 6;
const SM_ERR_LAUNCH_DENIED_BY_USER: isize = 11;
const SM_ERR_ALREADY_REGISTERED: isize = 12;

// AppleEvent constants (AE/AppleEvents.h & AE/AERegistry.h)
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

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
}

struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn new() -> Self {
        // SAFETY: libobjc is always linked in macOS GUI binaries; push/pop are paired via Drop.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: matches `objc_autoreleasePoolPush` on the same thread.
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
}

#[inline]
unsafe fn sel(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a valid NUL-terminated C string.
    unsafe { sel_registerName(name.as_ptr()) }
}

#[inline]
unsafe fn msg_send_id(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void {
    // SAFETY: casting `objc_msgSend` to the exact non-variadic ABI signature is required on ARM64.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_send_isize(receiver: *mut c_void, selector: *mut c_void) -> isize {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_send_u32(receiver: *mut c_void, selector: *mut c_void) -> u32 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_send_id_u32(receiver: *mut c_void, selector: *mut c_void, arg: u32) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
unsafe fn msg_send_bool_err(
    receiver: *mut c_void,
    selector: *mut c_void,
    err_out: *mut *mut c_void,
) -> bool {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, err_out) != 0 }
}

#[inline]
unsafe fn msg_send_void(receiver: *mut c_void, selector: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) };
}

#[inline]
unsafe fn msg_send_cstr(receiver: *mut c_void, selector: *mut c_void) -> *const c_char {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

fn ensure_service_management_loaded() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        // SAFETY: static path string; RTLD_LAZY | RTLD_LOCAL loads the system framework once.
        let handle = unsafe {
            dlopen(
                c"/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement"
                    .as_ptr(),
                RTLD_LAZY | RTLD_LOCAL,
            )
        };
        !handle.is_null()
    })
}

fn running_inside_app_bundle() -> bool {
    std::env::current_exe()
        .map(|exe| is_inside_macos_app_bundle(&exe))
        .unwrap_or(false)
}

unsafe fn sm_app_service_class() -> Option<*mut c_void> {
    if !running_inside_app_bundle() || !ensure_service_management_loaded() {
        return None;
    }
    // SAFETY: ServiceManagement.framework has been loaded; on macOS < 13 this returns null.
    let cls = unsafe { objc_getClass(c"SMAppService".as_ptr()) };
    (!cls.is_null()).then_some(cls)
}

unsafe fn main_app_service() -> Option<*mut c_void> {
    let cls = unsafe { sm_app_service_class()? };
    let svc = unsafe { msg_send_id(cls, sel(c"mainAppService")) };
    (!svc.is_null()).then_some(svc)
}

fn map_status(raw: isize) -> MacOsLoginItemStatus {
    match raw {
        SM_APP_SERVICE_NOT_REGISTERED => MacOsLoginItemStatus::NotRegistered,
        SM_APP_SERVICE_ENABLED => MacOsLoginItemStatus::Enabled,
        SM_APP_SERVICE_REQUIRES_APPROVAL => MacOsLoginItemStatus::RequiresApproval,
        SM_APP_SERVICE_NOT_FOUND => MacOsLoginItemStatus::NotFound,
        _ => MacOsLoginItemStatus::Unavailable,
    }
}

unsafe fn read_ns_error(err: *mut c_void) -> (isize, String) {
    if err.is_null() {
        return (0, "未知系统错误".into());
    }
    let code = unsafe { msg_send_isize(err, sel(c"code")) };
    let desc_ns = unsafe { msg_send_id(err, sel(c"localizedDescription")) };
    let msg = if desc_ns.is_null() {
        format!("SMAppService error code {code}")
    } else {
        let ptr = unsafe { msg_send_cstr(desc_ns, sel(c"UTF8String")) };
        if ptr.is_null() {
            format!("SMAppService error code {code}")
        } else {
            // SAFETY: `-[NSString UTF8String]` returns a NUL-terminated UTF-8 string valid for the autorelease pool's lifetime.
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    };
    (code, msg)
}

fn status() -> MacOsLoginItemStatus {
    let _pool = AutoreleasePool::new();
    // SAFETY: guarded by autorelease pool and null checks.
    unsafe {
        let Some(svc) = main_app_service() else {
            return MacOsLoginItemStatus::Unavailable;
        };
        map_status(msg_send_isize(svc, sel(c"status")))
    }
}

fn register() -> MacOsLoginItemRegisterResult {
    let _pool = AutoreleasePool::new();
    if !running_inside_app_bundle() {
        return MacOsLoginItemRegisterResult::FallbackToLaunchAgent(
            "not running inside a .app bundle".into(),
        );
    }
    // SAFETY: guarded by autorelease pool and null checks.
    unsafe {
        let Some(svc) = main_app_service() else {
            return MacOsLoginItemRegisterResult::FallbackToLaunchAgent(
                "SMAppService unavailable on this macOS version".into(),
            );
        };
        let current = map_status(msg_send_isize(svc, sel(c"status")));
        if current == MacOsLoginItemStatus::Enabled {
            return MacOsLoginItemRegisterResult::Enabled;
        }
        let mut err: *mut c_void = std::ptr::null_mut();
        let ok = msg_send_bool_err(svc, sel(c"registerAndReturnError:"), &mut err);
        let after = map_status(msg_send_isize(svc, sel(c"status")));
        if ok || after == MacOsLoginItemStatus::Enabled {
            return MacOsLoginItemRegisterResult::Enabled;
        }
        let (code, desc) = read_ns_error(err);
        if after == MacOsLoginItemStatus::RequiresApproval || code == SM_ERR_LAUNCH_DENIED_BY_USER {
            return MacOsLoginItemRegisterResult::RequiresApproval;
        }
        if code == SM_ERR_ALREADY_REGISTERED {
            return MacOsLoginItemRegisterResult::Enabled;
        }
        if code == SM_ERR_INVALID_SIGNATURE || code == SM_ERR_TOOL_NOT_VALID {
            return MacOsLoginItemRegisterResult::FallbackToLaunchAgent(format!(
                "{desc} (code={code})"
            ));
        }
        MacOsLoginItemRegisterResult::Failed(format!("注册 macOS 登录项失败：{desc}"))
    }
}

fn unregister() -> Result<(), String> {
    let _pool = AutoreleasePool::new();
    // SAFETY: guarded by autorelease pool and null checks.
    unsafe {
        let Some(svc) = main_app_service() else {
            return Ok(());
        };
        let current = map_status(msg_send_isize(svc, sel(c"status")));
        if matches!(
            current,
            MacOsLoginItemStatus::NotRegistered
                | MacOsLoginItemStatus::NotFound
                | MacOsLoginItemStatus::Unavailable
        ) {
            return Ok(());
        }
        let mut err: *mut c_void = std::ptr::null_mut();
        let ok = msg_send_bool_err(svc, sel(c"unregisterAndReturnError:"), &mut err);
        let after = map_status(msg_send_isize(svc, sel(c"status")));
        if ok
            || matches!(
                after,
                MacOsLoginItemStatus::NotRegistered | MacOsLoginItemStatus::NotFound
            )
        {
            return Ok(());
        }
        let (code, desc) = read_ns_error(err);
        if code == SM_ERR_JOB_NOT_FOUND {
            return Ok(());
        }
        Err(format!("取消 macOS 登录项失败：{desc}"))
    }
}

fn open_system_settings() {
    let _pool = AutoreleasePool::new();
    // SAFETY: guarded by autorelease pool and null checks.
    unsafe {
        if let Some(cls) = sm_app_service_class() {
            msg_send_void(cls, sel(c"openSystemSettingsLoginItems"));
            return;
        }
    }
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
        .spawn();
}

/// 检测当前进程是否经 macOS「登录时打开」（`SMAppService.mainApp` / Login Item）自动拉起。
///
/// 须在 `app.run` 回调（即 Cocoa `applicationDidFinishLaunching:` 期间）调用，此时
/// `NSAppleEventManager.sharedAppleEventManager.currentAppleEvent` 持有启动事件 `oapp`。
pub(super) fn launched_as_login_item() -> bool {
    let _pool = AutoreleasePool::new();
    // SAFETY: NSAppleEventManager is part of Foundation (always loaded on macOS GUI builds).
    unsafe {
        let cls = objc_getClass(c"NSAppleEventManager".as_ptr());
        if cls.is_null() {
            return false;
        }
        let mgr = msg_send_id(cls, sel(c"sharedAppleEventManager"));
        if mgr.is_null() {
            return false;
        }
        let event = msg_send_id(mgr, sel(c"currentAppleEvent"));
        if event.is_null() {
            return false;
        }
        if msg_send_u32(event, sel(c"eventID")) != K_AE_OPEN_APPLICATION {
            return false;
        }
        let prop = msg_send_id_u32(event, sel(c"paramDescriptorForKeyword:"), KEY_AE_PROP_DATA);
        if prop.is_null() {
            return false;
        }
        msg_send_u32(prop, sel(c"enumCodeValue")) == KEY_AE_LAUNCHED_AS_LOGIN_ITEM
    }
}

pub(super) fn register_hooks() {
    zenpie_desktop::autostart::register_macos_login_item_hooks(MacOsLoginItemHooks {
        status,
        register,
        unregister,
        open_system_settings,
    });
}

#[cfg(test)]
pub(super) fn status_for_test() -> MacOsLoginItemStatus {
    status()
}

#[cfg(test)]
pub(super) fn register_for_test() -> MacOsLoginItemRegisterResult {
    register()
}
