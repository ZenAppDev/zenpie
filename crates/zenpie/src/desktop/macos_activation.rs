#![expect(
    unsafe_code,
    reason = "macOS 通过 libobjc 向 NSApplication 设置 Accessory/Regular activation policy 并在打开窗口时激活应用"
)]

use std::ffi::{CStr, c_void};
use std::sync::Once;

use super::macos_objc::{
    AutoreleasePool, add_method, allocate_class_pair, class, msg_bool_isize, msg_bool_ptr,
    msg_bool_usize, msg_i32, msg_id, msg_id_i32, msg_isize, msg_void, msg_void_bool,
    msg_void_ptr_ptr_ptr_ptr, ns_string, register_class_pair, sel, shared_application,
};

const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;
const NS_APPLICATION_ACTIVATE_IGNORE_OTHER_APPS: usize = 2;

const ACCESSORY_GUARD_CLASS: &CStr = c"ZenPieAccessoryPolicyGuard";
const ACCESSORY_GUARD_NOTIFICATIONS: [&CStr; 3] = [
    c"NSApplicationWillBecomeActiveNotification",
    c"NSApplicationDidBecomeActiveNotification",
    c"NSApplicationDidFinishLaunchingNotification",
];

fn activation_policy() -> Option<isize> {
    let _pool = AutoreleasePool::new();
    let app = shared_application();
    if app.is_null() {
        return None;
    }
    Some(unsafe { msg_isize(app, sel(c"activationPolicy")) })
}

fn set_activation_policy(policy: isize) -> bool {
    let _pool = AutoreleasePool::new();
    let app = shared_application();
    if app.is_null() {
        return false;
    }
    unsafe { msg_bool_isize(app, sel(c"setActivationPolicy:"), policy) }
}

pub(super) fn set_accessory() {
    let _ = set_activation_policy(NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY);
}

pub(super) fn ensure_accessory() {
    if activation_policy() == Some(NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY) {
        return;
    }
    let _ = set_activation_policy(NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY);
}

extern "C" fn enforce_accessory_policy(
    _this: *mut c_void,
    _cmd: *mut c_void,
    _notification: *mut c_void,
) {
    ensure_accessory();
}

/// Registers an AppKit notification observer so LaunchServices reopening or activating
/// the tray process (e.g. on legacy bundles without `LSUIElement`) can never leave the
/// tray process promoted to `Regular` with a duplicate Dock icon.
pub(super) fn install_accessory_policy_guard() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let _pool = AutoreleasePool::new();
        let app = shared_application();
        if app.is_null() {
            return;
        }
        unsafe {
            let mut guard_cls = class(ACCESSORY_GUARD_CLASS);
            if guard_cls.is_null() {
                let ns_object = class(c"NSObject");
                if ns_object.is_null() {
                    return;
                }
                guard_cls = allocate_class_pair(ns_object, ACCESSORY_GUARD_CLASS, 0);
                if guard_cls.is_null() {
                    return;
                }
                let imp = enforce_accessory_policy
                    as extern "C" fn(*mut c_void, *mut c_void, *mut c_void)
                    as *const c_void;
                let _ = add_method(guard_cls, sel(c"enforceAccessoryPolicy:"), imp, c"v@:@");
                register_class_pair(guard_cls);
            }

            let alloc = msg_id(guard_cls, sel(c"alloc"));
            if alloc.is_null() {
                return;
            }
            // Intentionally retained for the lifetime of the tray process so
            // NSNotificationCenter always holds a valid observer target.
            let observer = msg_id(alloc, sel(c"init"));
            if observer.is_null() {
                return;
            }

            let center_cls = class(c"NSNotificationCenter");
            if center_cls.is_null() {
                return;
            }
            let center = msg_id(center_cls, sel(c"defaultCenter"));
            if center.is_null() {
                return;
            }

            let add_sel = sel(c"addObserver:selector:name:object:");
            let action_sel = sel(c"enforceAccessoryPolicy:");
            for notif in ACCESSORY_GUARD_NOTIFICATIONS {
                let name = ns_string(notif);
                if !name.is_null() {
                    msg_void_ptr_ptr_ptr_ptr(
                        center,
                        add_sel,
                        observer.cast(),
                        action_sel.cast(),
                        name.cast(),
                        app.cast(),
                    );
                }
            }
        }
    });
}

pub(super) fn set_regular() {
    let _ = set_activation_policy(NS_APPLICATION_ACTIVATION_POLICY_REGULAR);
}

pub(super) fn activate_app() {
    let _pool = AutoreleasePool::new();
    let app = shared_application();
    if app.is_null() {
        return;
    }
    unsafe {
        let modern = sel(c"activate");
        if msg_bool_ptr(app, sel(c"respondsToSelector:"), modern.cast()) {
            msg_void(app, modern);
        } else {
            msg_void_bool(app, sel(c"activateIgnoringOtherApps:"), true);
        }
    }
}

pub(super) fn frontmost_pid() -> Option<i32> {
    let _pool = AutoreleasePool::new();
    unsafe {
        let cls = class(c"NSWorkspace");
        if cls.is_null() {
            return None;
        }
        let workspace = msg_id(cls, sel(c"sharedWorkspace"));
        if workspace.is_null() {
            return None;
        }
        let app = msg_id(workspace, sel(c"frontmostApplication"));
        if app.is_null() {
            return None;
        }
        Some(msg_i32(app, sel(c"processIdentifier")))
    }
}

pub(super) fn activate_pid(pid: i32) {
    let _pool = AutoreleasePool::new();
    unsafe {
        let cls = class(c"NSRunningApplication");
        if cls.is_null() {
            return;
        }
        let app = msg_id_i32(cls, sel(c"runningApplicationWithProcessIdentifier:"), pid);
        if !app.is_null() {
            let _ = msg_bool_usize(
                app,
                sel(c"activateWithOptions:"),
                NS_APPLICATION_ACTIVATE_IGNORE_OTHER_APPS,
            );
        }
    }
}
