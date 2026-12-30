#![expect(
    unsafe_code,
    reason = "Direct Win32 advapi32/user32 registry and environment broadcast APIs avoid spawning reg.exe"
)]

use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};

type Hkey = *mut c_void;

const HKEY_CURRENT_USER: Hkey = std::ptr::without_provenance_mut((0x8000_0001u32 as i32) as usize);
const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const HWND_BROADCAST: *mut c_void = std::ptr::without_provenance_mut(0xFFFF);
const WM_SETTINGCHANGE: u32 = 0x001A;
const SMTO_ABORTIFHUNG: u32 = 0x0002;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        hkey: Hkey,
        sub_key: *const u16,
        options: u32,
        sam_desired: u32,
        result: *mut Hkey,
    ) -> u32;
    fn RegCreateKeyExW(
        hkey: Hkey,
        sub_key: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        sam_desired: u32,
        security_attributes: *const c_void,
        result: *mut Hkey,
        disposition: *mut u32,
    ) -> u32;
    fn RegQueryValueExW(
        hkey: Hkey,
        value_name: *const u16,
        reserved: *mut u32,
        value_type: *mut u32,
        data: *mut u8,
        data_len: *mut u32,
    ) -> u32;
    fn RegSetValueExW(
        hkey: Hkey,
        value_name: *const u16,
        reserved: u32,
        value_type: u32,
        data: *const u8,
        data_len: u32,
    ) -> u32;
    fn RegDeleteValueW(hkey: Hkey, value_name: *const u16) -> u32;
    fn RegCloseKey(hkey: Hkey) -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SendMessageTimeoutW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
}

struct OwnedRegKey(Hkey);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win32_err(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

fn open_hkcu(sub_key: &str, access: u32) -> io::Result<Option<OwnedRegKey>> {
    let sub_w = to_wide_nul(sub_key);
    let mut handle: Hkey = null_mut();
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, access, &mut handle) };
    match status {
        ERROR_SUCCESS => Ok(Some(OwnedRegKey(handle))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        code => Err(win32_err(code)),
    }
}

fn create_hkcu(sub_key: &str, access: u32) -> io::Result<OwnedRegKey> {
    let sub_w = to_wide_nul(sub_key);
    let mut handle: Hkey = null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub_w.as_ptr(),
            0,
            null(),
            0,
            access,
            null(),
            &mut handle,
            null_mut(),
        )
    };
    if status == ERROR_SUCCESS {
        Ok(OwnedRegKey(handle))
    } else {
        Err(win32_err(status))
    }
}

pub fn read_hkcu_dword(sub_key: &str, value_name: &str) -> io::Result<Option<u32>> {
    let Some(key) = open_hkcu(sub_key, KEY_QUERY_VALUE)? else {
        return Ok(None);
    };
    let name_w = to_wide_nul(value_name);
    let mut reg_type = 0u32;
    let mut value = 0u32;
    let mut byte_len = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null_mut(),
            &mut reg_type,
            (&raw mut value).cast::<u8>(),
            &mut byte_len,
        )
    };
    match status {
        ERROR_SUCCESS if reg_type == REG_DWORD && byte_len == 4 => Ok(Some(value)),
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(None),
        code => Err(win32_err(code)),
    }
}

pub fn read_hkcu_string(sub_key: &str, value_name: &str) -> io::Result<Option<String>> {
    let Some(key) = open_hkcu(sub_key, KEY_QUERY_VALUE)? else {
        return Ok(None);
    };
    let name_w = to_wide_nul(value_name);
    let mut reg_type = 0u32;
    let mut byte_len = 0u32;
    let probe = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null_mut(),
            &mut reg_type,
            null_mut(),
            &mut byte_len,
        )
    };
    match probe {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(None),
        code => return Err(win32_err(code)),
    }
    if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
        return Ok(None);
    }
    let mut wide = vec![0u16; (byte_len as usize).div_ceil(2)];
    for _ in 0..2 {
        let mut cap = u32::try_from(wide.len().saturating_mul(2))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "registry value too large"))?;
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                null_mut(),
                &mut reg_type,
                wide.as_mut_ptr().cast::<u8>(),
                &mut cap,
            )
        };
        match status {
            ERROR_SUCCESS => {
                if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
                    return Ok(None);
                }
                let unit_len = (cap as usize / 2).min(wide.len());
                let slice = &wide[..unit_len];
                let end = slice
                    .iter()
                    .rposition(|&ch| ch != 0)
                    .map_or(0, |idx| idx + 1);
                return Ok(Some(String::from_utf16_lossy(&slice[..end])));
            }
            ERROR_MORE_DATA => {
                wide.resize((cap as usize).div_ceil(2), 0);
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            code => return Err(win32_err(code)),
        }
    }
    Err(win32_err(ERROR_MORE_DATA))
}

fn write_hkcu_string_typed(
    sub_key: &str,
    value_name: &str,
    value: &str,
    reg_type: u32,
) -> io::Result<()> {
    let key = create_hkcu(sub_key, KEY_SET_VALUE)?;
    let name_w = to_wide_nul(value_name);
    let value_w = to_wide_nul(value);
    let byte_len = u32::try_from(value_w.len().saturating_mul(2))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "registry value too large"))?;
    let status = unsafe {
        RegSetValueExW(
            key.0,
            name_w.as_ptr(),
            0,
            reg_type,
            value_w.as_ptr().cast::<u8>(),
            byte_len,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(win32_err(status))
    }
}

pub fn write_hkcu_string(sub_key: &str, value_name: &str, value: &str) -> io::Result<()> {
    write_hkcu_string_typed(sub_key, value_name, value, REG_SZ)
}

pub fn write_hkcu_expand_string(sub_key: &str, value_name: &str, value: &str) -> io::Result<()> {
    write_hkcu_string_typed(sub_key, value_name, value, REG_EXPAND_SZ)
}

pub fn delete_hkcu_value(sub_key: &str, value_name: &str) -> io::Result<()> {
    let Some(key) = open_hkcu(sub_key, KEY_SET_VALUE)? else {
        return Ok(());
    };
    let name_w = to_wide_nul(value_name);
    let status = unsafe { RegDeleteValueW(key.0, name_w.as_ptr()) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(win32_err(code)),
    }
}

pub fn broadcast_environment_change() {
    let env_w = to_wide_nul("Environment");
    let mut result = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            env_w.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5000,
            &mut result,
        );
    }
}
