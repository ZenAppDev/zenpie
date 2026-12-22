#![expect(
    unsafe_code,
    reason = "macOS 通过 libobjc 向 NSApplication 设置 Accessory/Regular activation policy 并在打开窗口时激活应用"
)]

use super::macos_objc::{
    AutoreleasePool, class, msg_bool_isize, msg_bool_ptr, msg_bool_usize, msg_i32, msg_id,
    msg_id_i32, msg_void, msg_void_bool, sel, shared_application,
};

const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;
const NS_APPLICATION_ACTIVATE_IGNORE_OTHER_APPS: usize = 2;

fn set_activation_policy(policy: isize) {
    let _pool = AutoreleasePool::new();
    let app = shared_application();
    if !app.is_null() {
        unsafe {
            let _ = msg_bool_isize(app, sel(c"setActivationPolicy:"), policy);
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
