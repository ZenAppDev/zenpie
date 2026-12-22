#![expect(
    unsafe_code,
    reason = "macOS 旧版 SMAppService 登录项以 AppleEvent keyAELaunchedAsLogInItem 启动应用时，需要路由到 --tray 而非打开主界面"
)]

use super::macos_objc::{AutoreleasePool, class, msg_id, msg_id_u32, msg_u32, sel};

const K_AE_OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
const KEY_AE_PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
const KEY_AE_LAUNCHED_AS_LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");

pub(super) fn launched_as_login_item() -> bool {
    let _pool = AutoreleasePool::new();
    unsafe {
        let cls = class(c"NSAppleEventManager");
        if cls.is_null() {
            return false;
        }
        let mgr = msg_id(cls, sel(c"sharedAppleEventManager"));
        if mgr.is_null() {
            return false;
        }
        let event = msg_id(mgr, sel(c"currentAppleEvent"));
        if event.is_null() {
            return false;
        }
        if msg_u32(event, sel(c"eventID")) != K_AE_OPEN_APPLICATION {
            return false;
        }
        let prop = msg_id_u32(event, sel(c"paramDescriptorForKeyword:"), KEY_AE_PROP_DATA);
        if prop.is_null() {
            return false;
        }
        msg_u32(prop, sel(c"enumCodeValue")) == KEY_AE_LAUNCHED_AS_LOGIN_ITEM
    }
}
