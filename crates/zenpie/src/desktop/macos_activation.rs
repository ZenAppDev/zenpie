#![expect(
    unsafe_code,
    reason = "macOS 通过 libobjc 向 NSApplication 设置 Accessory/Regular activation policy 并在打开窗口时激活应用"
)]

use std::ffi::{CStr, c_void};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use super::macos_objc::{
    AutoreleasePool, add_method, allocate_class_pair, class, class_name, get_instance_method,
    get_method_implementation, msg_bool_isize, msg_bool_ptr, msg_bool_usize, msg_i32, msg_id,
    msg_id_i32, msg_id_usize, msg_isize, msg_usize, msg_void, msg_void_bool,
    msg_void_ptr_ptr_ptr_ptr, msg_void_usize, ns_string, object_class, register_class_pair, sel,
    set_method_implementation, shared_application,
};

const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;
const NS_APPLICATION_ACTIVATE_IGNORE_OTHER_APPS: usize = 2;
const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
const NS_WINDOW_COLLECTION_BEHAVIOR_TRANSIENT: usize = 1 << 3;
const NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE: usize = 1 << 6;
const NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY: usize = 1 << 8;
const POPOVER_COLLECTION_BEHAVIOR: usize = NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
    | NS_WINDOW_COLLECTION_BEHAVIOR_TRANSIENT
    | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE
    | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;

static ORIG_SET_ACTIVATION_POLICY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_ACTIVATE_IGNORING: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_ACTIVATE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// Suppresses winit's implicit startup `activateIgnoringOtherApps:` while the tray
/// event loop boots, then releases so popover focus and AppKit activation work normally.
static SUPPRESS_STARTUP_ACTIVATE: AtomicBool = AtomicBool::new(false);

fn clamp_tray_activation_policy(policy: isize) -> isize {
    if policy == NS_APPLICATION_ACTIVATION_POLICY_REGULAR {
        NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY
    } else {
        policy
    }
}

fn is_popover_window_class(name: &str) -> bool {
    matches!(name, "WinitWindow" | "WinitPanel")
}

unsafe fn swizzle_method(
    cls: *mut c_void,
    selector: *mut c_void,
    replacement: *const c_void,
    orig_slot: &AtomicPtr<c_void>,
) {
    let method = unsafe { get_instance_method(cls, selector) };
    if method.is_null() {
        return;
    }
    let orig = unsafe { get_method_implementation(method) };
    if orig.is_null() {
        return;
    }
    orig_slot.store(orig.cast_mut(), Ordering::Release);
    let _ = unsafe { set_method_implementation(method, replacement) };
}

extern "C" fn swizzled_set_activation_policy(
    this: *mut c_void,
    cmd: *mut c_void,
    policy: isize,
) -> i8 {
    let clamped = clamp_tray_activation_policy(policy);
    let orig = ORIG_SET_ACTIVATION_POLICY.load(Ordering::Acquire);
    if orig.is_null() {
        return 0;
    }
    let f = unsafe {
        std::mem::transmute::<
            *const c_void,
            unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> i8,
        >(orig)
    };
    unsafe { f(this, cmd, clamped) }
}

extern "C" fn swizzled_activate_ignoring(this: *mut c_void, cmd: *mut c_void, flag: i8) {
    if SUPPRESS_STARTUP_ACTIVATE.load(Ordering::Acquire) {
        return;
    }
    let orig = ORIG_ACTIVATE_IGNORING.load(Ordering::Acquire);
    if orig.is_null() {
        return;
    }
    let f = unsafe {
        std::mem::transmute::<*const c_void, unsafe extern "C" fn(*mut c_void, *mut c_void, i8)>(
            orig,
        )
    };
    unsafe { f(this, cmd, flag) };
}

extern "C" fn swizzled_activate(this: *mut c_void, cmd: *mut c_void) {
    if SUPPRESS_STARTUP_ACTIVATE.load(Ordering::Acquire) {
        return;
    }
    let orig = ORIG_ACTIVATE.load(Ordering::Acquire);
    if orig.is_null() {
        return;
    }
    let f = unsafe {
        std::mem::transmute::<*const c_void, unsafe extern "C" fn(*mut c_void, *mut c_void)>(orig)
    };
    unsafe { f(this, cmd) };
}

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

pub(super) fn lock_tray_accessory_mode() {
    static LOCKED: Once = Once::new();
    LOCKED.call_once(|| {
        SUPPRESS_STARTUP_ACTIVATE.store(true, Ordering::Release);
        let _pool = AutoreleasePool::new();
        let app = shared_application();
        if !app.is_null() {
            unsafe {
                let ns_app = class(c"NSApplication");
                if !ns_app.is_null() {
                    swizzle_method(
                        ns_app,
                        sel(c"setActivationPolicy:"),
                        swizzled_set_activation_policy
                            as extern "C" fn(*mut c_void, *mut c_void, isize) -> i8
                            as *const c_void,
                        &ORIG_SET_ACTIVATION_POLICY,
                    );
                    swizzle_method(
                        ns_app,
                        sel(c"activateIgnoringOtherApps:"),
                        swizzled_activate_ignoring as extern "C" fn(*mut c_void, *mut c_void, i8)
                            as *const c_void,
                        &ORIG_ACTIVATE_IGNORING,
                    );
                    swizzle_method(
                        ns_app,
                        sel(c"activate"),
                        swizzled_activate as extern "C" fn(*mut c_void, *mut c_void)
                            as *const c_void,
                        &ORIG_ACTIVATE,
                    );
                }
            }
        }
        set_accessory();
        install_accessory_policy_guard();
    });
}

pub(super) fn allow_tray_activation() {
    SUPPRESS_STARTUP_ACTIVATE.store(false, Ordering::Release);
}

pub(super) fn configure_popover_windows() {
    let _pool = AutoreleasePool::new();
    let app = shared_application();
    if app.is_null() {
        return;
    }
    unsafe {
        let windows = msg_id(app, sel(c"windows"));
        if windows.is_null() {
            return;
        }
        let count = msg_usize(windows, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let get_behavior = sel(c"collectionBehavior");
        let set_behavior = sel(c"setCollectionBehavior:");
        for idx in 0..count {
            let win = msg_id_usize(windows, obj_at, idx);
            if win.is_null() {
                continue;
            }
            let cls = object_class(win);
            if cls.is_null() {
                continue;
            }
            let raw_name = class_name(cls);
            if raw_name.is_null() {
                continue;
            }
            let name = CStr::from_ptr(raw_name).to_string_lossy();
            if !is_popover_window_class(&name) {
                continue;
            }
            if msg_usize(win, get_behavior) != POPOVER_COLLECTION_BEHAVIOR {
                msg_void_usize(win, set_behavior, POPOVER_COLLECTION_BEHAVIOR);
            }
        }
    }
}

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
    SUPPRESS_STARTUP_ACTIVATE.store(false, Ordering::Release);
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

#[cfg(test)]
mod tests {
    use super::{
        NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY, NS_APPLICATION_ACTIVATION_POLICY_REGULAR,
        NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES,
        NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY,
        NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE, NS_WINDOW_COLLECTION_BEHAVIOR_TRANSIENT,
        POPOVER_COLLECTION_BEHAVIOR, clamp_tray_activation_policy, is_popover_window_class,
    };

    #[test]
    fn clamp_policy_prevents_regular_promotion() {
        assert_eq!(
            clamp_tray_activation_policy(NS_APPLICATION_ACTIVATION_POLICY_REGULAR),
            NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY
        );
        assert_eq!(
            clamp_tray_activation_policy(NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY),
            NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY
        );
        assert_eq!(clamp_tray_activation_policy(2), 2);
    }

    #[test]
    fn popover_window_filter_skips_system_status_bar_windows() {
        assert!(is_popover_window_class("WinitWindow"));
        assert!(is_popover_window_class("WinitPanel"));
        assert!(!is_popover_window_class("NSStatusBarWindow"));
        assert!(!is_popover_window_class("NSCarbonMenuWindow"));
        assert!(!is_popover_window_class("NSToolTipWindow"));
        assert!(!is_popover_window_class("NSWindow"));
    }

    #[test]
    fn popover_behavior_includes_fullscreen_auxiliary() {
        assert_eq!(
            POPOVER_COLLECTION_BEHAVIOR,
            NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
                | NS_WINDOW_COLLECTION_BEHAVIOR_TRANSIENT
                | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE
                | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY
        );
    }
}
