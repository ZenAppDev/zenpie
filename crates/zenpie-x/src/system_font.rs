#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "macOS 字体预检直接调用 CoreFoundation/CoreText C ABI，零新增依赖并避免 cpui 回退全盘扫描"
)]
mod macos {
    use std::ffi::{CStr, OsStr, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> *const c_void;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFURLGetTypeID() -> usize;
        fn CFURLGetFileSystemRepresentation(
            url: *const c_void,
            resolve_against_base: u8,
            buffer: *mut u8,
            max_buf_len: isize,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        static kCTFontURLAttribute: *const c_void;
        fn CTFontDescriptorCreateWithNameAndSize(name: *const c_void, size: f64) -> *const c_void;
        fn CTFontDescriptorCreateMatchingFontDescriptor(
            descriptor: *const c_void,
            mandatory_attributes: *const c_void,
        ) -> *const c_void;
        fn CTFontDescriptorCopyAttribute(
            descriptor: *const c_void,
            attribute: *const c_void,
        ) -> *const c_void;
    }

    struct CfRef(*const c_void);

    impl CfRef {
        fn new(ptr: *const c_void) -> Option<Self> {
            if ptr.is_null() { None } else { Some(Self(ptr)) }
        }
    }

    impl Drop for CfRef {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }

    fn coretext_has_file(name: &str) -> bool {
        let bytes = name.as_bytes();
        let Ok(len) = isize::try_from(bytes.len()) else {
            return false;
        };
        let Some(cf_name) = CfRef::new(unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                bytes.as_ptr(),
                len,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        }) else {
            return false;
        };
        let Some(desc) =
            CfRef::new(unsafe { CTFontDescriptorCreateWithNameAndSize(cf_name.0, 0.0) })
        else {
            return false;
        };
        let Some(matched) = CfRef::new(unsafe {
            CTFontDescriptorCreateMatchingFontDescriptor(desc.0, std::ptr::null())
        }) else {
            return false;
        };
        let Some(attr) =
            CfRef::new(unsafe { CTFontDescriptorCopyAttribute(matched.0, kCTFontURLAttribute) })
        else {
            return false;
        };
        if unsafe { CFGetTypeID(attr.0) != CFURLGetTypeID() } {
            return false;
        }
        let mut buf = [0u8; 4096];
        let ok = unsafe {
            CFURLGetFileSystemRepresentation(attr.0, 1, buf.as_mut_ptr(), buf.len() as isize)
        };
        if ok == 0 {
            return false;
        }
        let Ok(cstr) = CStr::from_bytes_until_nul(&buf) else {
            return false;
        };
        Path::new(OsStr::from_bytes(cstr.to_bytes())).is_file()
    }

    pub(super) fn has_exact_system_font(name: &str) -> bool {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.starts_with('.') || trimmed.len() > 256 {
            return false;
        }
        if coretext_has_file(trimmed) {
            return true;
        }
        let fallback = if trimmed.eq_ignore_ascii_case("sf mono") {
            "/System/Library/Fonts/SFNSMono.ttf"
        } else if trimmed.eq_ignore_ascii_case("sf pro") {
            "/System/Library/Fonts/SFNS.ttf"
        } else {
            return false;
        };
        Path::new(fallback).is_file()
    }
}

pub fn has_exact_system_font(name: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::has_exact_system_font(name)
    }
    #[cfg(not(target_os = "macos"))]
    {
        !name.trim().is_empty()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::has_exact_system_font;

    #[test]
    fn resolves_builtin_macos_fonts_and_rejects_missing() {
        assert!(has_exact_system_font("Menlo"));
        assert!(has_exact_system_font("Helvetica Neue"));
        assert!(has_exact_system_font("SF Pro"));
        assert!(has_exact_system_font("SF Mono"));
        assert!(!has_exact_system_font(""));
        assert!(!has_exact_system_font(".SFNS-Regular"));
        assert!(!has_exact_system_font("ZenPieNonExistentFontFamily_12345"));
    }
}
