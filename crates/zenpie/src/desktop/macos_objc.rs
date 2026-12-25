#![expect(
    unsafe_code,
    reason = "macOS 桌面集成通过 libobjc 调用 AppKit/Foundation API，零新增依赖"
)]

use std::ffi::{CStr, c_char, c_void};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NsPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NsSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NsRect {
    pub origin: NsPoint,
    pub size: NsSize,
}

impl NsRect {
    pub(super) fn is_finite_positive(self) -> bool {
        self.origin.x.is_finite()
            && self.origin.y.is_finite()
            && self.size.width.is_finite()
            && self.size.height.is_finite()
            && self.size.width > 0.0
            && self.size.height > 0.0
    }

    pub(super) fn center(self) -> NsPoint {
        NsPoint {
            x: self.origin.x + self.size.width * 0.5,
            y: self.origin.y + self.size.height * 0.5,
        }
    }
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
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
    fn class_getInstanceMethod(cls: *mut c_void, name: *mut c_void) -> *mut c_void;
    fn method_getImplementation(method: *mut c_void) -> *const c_void;
    fn method_setImplementation(method: *mut c_void, imp: *const c_void) -> *const c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn object_getClass(obj: *mut c_void) -> *mut c_void;
    fn class_getName(cls: *const c_void) -> *const c_char;
    fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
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
        if !self.0.is_null() {
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
}

#[inline]
pub(super) unsafe fn class(name: &CStr) -> *mut c_void {
    unsafe { objc_getClass(name.as_ptr()) }
}

#[inline]
pub(super) unsafe fn allocate_class_pair(
    superclass: *mut c_void,
    name: &CStr,
    extra_bytes: usize,
) -> *mut c_void {
    unsafe { objc_allocateClassPair(superclass, name.as_ptr(), extra_bytes) }
}

#[inline]
pub(super) unsafe fn register_class_pair(cls: *mut c_void) {
    unsafe { objc_registerClassPair(cls) };
}

#[inline]
pub(super) unsafe fn add_method(
    cls: *mut c_void,
    selector: *mut c_void,
    imp: *const c_void,
    types: &CStr,
) -> bool {
    unsafe { class_addMethod(cls, selector, imp, types.as_ptr()) != 0 }
}

#[inline]
pub(super) unsafe fn get_instance_method(cls: *mut c_void, selector: *mut c_void) -> *mut c_void {
    unsafe { class_getInstanceMethod(cls, selector) }
}

#[inline]
pub(super) unsafe fn get_method_implementation(method: *mut c_void) -> *const c_void {
    unsafe { method_getImplementation(method) }
}

#[inline]
pub(super) unsafe fn set_method_implementation(
    method: *mut c_void,
    imp: *const c_void,
) -> *const c_void {
    unsafe { method_setImplementation(method, imp) }
}

#[inline]
pub(super) unsafe fn sel(name: &CStr) -> *mut c_void {
    unsafe { sel_registerName(name.as_ptr()) }
}

#[inline]
pub(super) unsafe fn object_class(obj: *mut c_void) -> *mut c_void {
    unsafe { object_getClass(obj) }
}

#[inline]
pub(super) unsafe fn class_name(cls: *const c_void) -> *const c_char {
    unsafe { class_getName(cls) }
}

#[inline]
pub(super) unsafe fn msg_id(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector) }
}

#[inline]
pub(super) unsafe fn msg_id_ptr(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: *const c_void,
) -> *mut c_void {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> *mut c_void,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
pub(super) unsafe fn msg_id_ptr_ptr(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg1: *const c_void,
    arg2: *const c_void,
) -> *mut c_void {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(
                *mut c_void,
                *mut c_void,
                *const c_void,
                *const c_void,
            ) -> *mut c_void,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg1, arg2) }
}

#[inline]
pub(super) unsafe fn msg_id_usize(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: usize,
) -> *mut c_void {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
pub(super) unsafe fn msg_id_u32(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: u32,
) -> *mut c_void {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> *mut c_void,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
pub(super) unsafe fn msg_id_i32(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: i32,
) -> *mut c_void {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
pub(super) unsafe fn msg_id_rect(
    receiver: *mut c_void,
    selector: *mut c_void,
    rect: NsRect,
) -> *mut c_void {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, NsRect) -> *mut c_void,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, rect) }
}

#[inline]
pub(super) unsafe fn msg_void(receiver: *mut c_void, selector: *mut c_void) {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void)>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) };
}

#[inline]
pub(super) unsafe fn msg_void_bool(receiver: *mut c_void, selector: *mut c_void, arg: bool) {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, i8)>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector, i8::from(arg)) };
}

#[inline]
pub(super) unsafe fn msg_void_ptr(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: *const c_void,
) {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void),
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
pub(super) unsafe fn msg_void_ptr_usize(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg1: *const c_void,
    arg2: usize,
) {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void, usize),
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg1, arg2) };
}

#[inline]
pub(super) unsafe fn msg_void_ptr_ptr_ptr_ptr(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg1: *const c_void,
    arg2: *const c_void,
    arg3: *const c_void,
    arg4: *const c_void,
) {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(
                *mut c_void,
                *mut c_void,
                *const c_void,
                *const c_void,
                *const c_void,
                *const c_void,
            ),
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg1, arg2, arg3, arg4) };
}

#[inline]
pub(super) unsafe fn msg_void_isize(receiver: *mut c_void, selector: *mut c_void, arg: isize) {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, isize)>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
pub(super) unsafe fn msg_void_usize(receiver: *mut c_void, selector: *mut c_void, arg: usize) {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, usize)>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
pub(super) unsafe fn msg_void_f64(receiver: *mut c_void, selector: *mut c_void, arg: f64) {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, f64)>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector, arg) };
}

#[inline]
pub(super) unsafe fn msg_void_rect(receiver: *mut c_void, selector: *mut c_void, rect: NsRect) {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, NsRect)>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector, rect) };
}

#[inline]
pub(super) unsafe fn msg_bool(receiver: *mut c_void, selector: *mut c_void) -> bool {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> i8>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) != 0 }
}

#[inline]
pub(super) unsafe fn msg_bool_ptr(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: *const c_void,
) -> bool {
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> i8,
        >(objc_msgSend as *const ())
    };
    unsafe { f(receiver, selector, arg) != 0 }
}

#[inline]
pub(super) unsafe fn msg_bool_isize(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: isize,
) -> bool {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> i8>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector, arg) != 0 }
}

#[inline]
pub(super) unsafe fn msg_bool_usize(
    receiver: *mut c_void,
    selector: *mut c_void,
    arg: usize,
) -> bool {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> i8>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector, arg) != 0 }
}

#[inline]
pub(super) unsafe fn msg_u32(receiver: *mut c_void, selector: *mut c_void) -> u32 {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) }
}

#[inline]
pub(super) unsafe fn msg_i32(receiver: *mut c_void, selector: *mut c_void) -> i32 {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) }
}

#[inline]
pub(super) unsafe fn msg_isize(receiver: *mut c_void, selector: *mut c_void) -> isize {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) }
}

#[inline]
pub(super) unsafe fn msg_usize(receiver: *mut c_void, selector: *mut c_void) -> usize {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) }
}

#[inline]
pub(super) unsafe fn msg_f64(receiver: *mut c_void, selector: *mut c_void) -> f64 {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> f64>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) }
}

#[inline]
pub(super) unsafe fn msg_point(receiver: *mut c_void, selector: *mut c_void) -> NsPoint {
    let f = unsafe {
        std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> NsPoint>(
            objc_msgSend as *const (),
        )
    };
    unsafe { f(receiver, selector) }
}

#[inline]
pub(super) unsafe fn msg_rect(receiver: *mut c_void, selector: *mut c_void) -> NsRect {
    #[cfg(target_arch = "x86_64")]
    {
        let mut out = NsRect {
            origin: NsPoint { x: 0.0, y: 0.0 },
            size: NsSize {
                width: 0.0,
                height: 0.0,
            },
        };
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut NsRect, *mut c_void, *mut c_void),
            >(objc_msgSend_stret as *const ())
        };
        unsafe { f(&raw mut out, receiver, selector) };
        out
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> NsRect>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(receiver, selector) }
    }
}

#[inline]
pub(super) unsafe fn msg_add_subview_positioned(
    parent: *mut c_void,
    subview: *mut c_void,
    place: isize,
    other: *const c_void,
) {
    let selector = unsafe { sel(c"addSubview:positioned:relativeTo:") };
    let f = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, isize, *const c_void),
        >(objc_msgSend as *const ())
    };
    unsafe { f(parent, selector, subview, place, other) };
}

pub(super) fn shared_application() -> *mut c_void {
    unsafe {
        let cls = class(c"NSApplication");
        if cls.is_null() {
            return std::ptr::null_mut();
        }
        msg_id(cls, sel(c"sharedApplication"))
    }
}

pub(super) unsafe fn ns_string(cstr: &CStr) -> *mut c_void {
    let cls = unsafe { class(c"NSString") };
    if cls.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { msg_id_ptr(cls, sel(c"stringWithUTF8String:"), cstr.as_ptr().cast()) }
}
