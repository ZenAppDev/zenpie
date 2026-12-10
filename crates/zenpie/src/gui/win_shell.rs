//! Windows brand window icons (`WM_SETICON`) and pure-Rust COM `.lnk` shortcuts / known folders.

#![expect(
    unsafe_code,
    reason = "Windows 任务栏/窗口图标（CreateIconFromResourceEx + WM_SETICON）与快捷方式/已知目录（IShellLinkW/IPersistFile/SHGetKnownFolderPath）调用系统 Win32/COM API，零 powershell 弹窗且零 C 依赖"
)]

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::OnceLock;

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    ShellLink,
};
use windows::core::{GUID, HSTRING, Interface};
use zenpie_desktop::win_install::{InstallBackends, ShortcutSpec};

const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const ICON_VERSION: u32 = 0x0003_0000;
const APP_ICO: &[u8] = include_bytes!("../../../../assets/brand/icons/zenpie-graphite-light.ico");

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateIconFromResourceEx(
        presbits: *const u8,
        dw_res_size: u32,
        f_icon: i32,
        dw_ver: u32,
        cx_desired: i32,
        cy_desired: i32,
        flags: u32,
    ) -> *mut c_void;
    fn EnumWindows(
        lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
        lparam: isize,
    ) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
}

/// 从标准 `.ico` 二进制中挑选最接近目标边长的帧数据切片（兼容 PNG 与 DIB 帧）。
fn pick_ico_frame(ico: &[u8], target: u32) -> Option<(&[u8], i32)> {
    if ico.len() < 6 {
        return None;
    }
    let kind = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if kind != 1 || count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<(u32, &[u8], i32)> = None;
    for i in 0..count {
        let base = 6 + i * 16;
        let raw_w = u32::from(ico[base]);
        let dim = if raw_w == 0 { 256 } else { raw_w };
        let len = u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]])
            as usize;
        let off = u32::from_le_bytes([
            ico[base + 12],
            ico[base + 13],
            ico[base + 14],
            ico[base + 15],
        ]) as usize;
        let Some(slice) = ico.get(off..off.saturating_add(len)) else {
            continue;
        };
        let dist = dim.abs_diff(target);
        if best.is_none_or(|(best_dist, _, _)| dist < best_dist) {
            best = Some((dist, slice, dim as i32));
        }
    }
    best.map(|(_, slice, dim)| (slice, dim))
}

struct IconHandles {
    pid: u32,
    big: isize,
    small: isize,
}

unsafe extern "system" fn enum_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
    let state = unsafe { &*(lparam as *const IconHandles) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == state.pid {
        if state.big != 0 {
            unsafe { SendMessageW(hwnd, WM_SETICON, ICON_BIG, state.big) };
        }
        if state.small != 0 {
            unsafe { SendMessageW(hwnd, WM_SETICON, ICON_SMALL, state.small) };
        }
    }
    1
}

static CACHED_ICONS: OnceLock<(isize, isize)> = OnceLock::new();

/// 为当前进程的所有顶层窗口应用 ZenPie 品牌大小图标（任务栏、Alt-Tab 与窗口标题栏）。
/// 复用已创建的 `HICON` 句柄，避免托盘反复重建主窗口时泄漏 USER 图标对象。
pub(super) fn apply_process_window_icons() {
    let &(big, small) = CACHED_ICONS.get_or_init(|| {
        let create = |target: u32| -> isize {
            let Some((slice, dim)) = pick_ico_frame(APP_ICO, target) else {
                return 0;
            };
            let Ok(len) = u32::try_from(slice.len()) else {
                return 0;
            };
            let h = unsafe {
                CreateIconFromResourceEx(slice.as_ptr(), len, 1, ICON_VERSION, dim, dim, 0)
            };
            h as isize
        };
        (create(256), create(32))
    });
    let state = IconHandles {
        pid: unsafe { GetCurrentProcessId() },
        big,
        small,
    };
    if state.big != 0 || state.small != 0 {
        unsafe { EnumWindows(enum_cb, (&raw const state) as isize) };
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Current thread is already initialized in MTA; COM calls still work without uninit.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("CoInitializeEx failed: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

pub(super) fn create_shortcut(spec: &ShortcutSpec) -> Result<(), String> {
    if let Some(parent) = spec.link_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let _com = ComGuard::init()?;
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;

    let target = HSTRING::from(spec.target_path.as_os_str());
    let working_dir = HSTRING::from(spec.working_dir.as_os_str());
    let icon_path = HSTRING::from(spec.icon_path.as_os_str());
    let link_path = HSTRING::from(spec.link_path.as_os_str());

    unsafe {
        link.SetPath(&target)
            .map_err(|e| format!("IShellLinkW::SetPath failed: {e}"))?;
        link.SetWorkingDirectory(&working_dir)
            .map_err(|e| format!("IShellLinkW::SetWorkingDirectory failed: {e}"))?;
        link.SetIconLocation(&icon_path, spec.icon_index)
            .map_err(|e| format!("IShellLinkW::SetIconLocation failed: {e}"))?;
        if !spec.description.is_empty() {
            let desc = HSTRING::from(spec.description.as_str());
            link.SetDescription(&desc)
                .map_err(|e| format!("IShellLinkW::SetDescription failed: {e}"))?;
        }
        if !spec.arguments.is_empty() {
            let args = HSTRING::from(spec.arguments.as_str());
            link.SetArguments(&args)
                .map_err(|e| format!("IShellLinkW::SetArguments failed: {e}"))?;
        }
    }

    let persist: IPersistFile = link
        .cast()
        .map_err(|e| format!("QueryInterface(IPersistFile) failed: {e}"))?;
    unsafe { persist.Save(&link_path, true) }
        .map_err(|e| format!("IPersistFile::Save failed: {e}"))?;
    Ok(())
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    let pwstr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    let wide = unsafe { pwstr.as_wide() };
    let path = if wide.is_empty() {
        None
    } else {
        Some(PathBuf::from(OsString::from_wide(wide)))
    };
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
    path
}

fn known_desktop_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop)
}

fn known_programs_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs)
}

pub(super) fn register_backends() {
    zenpie_desktop::win_install::register_install_backends(InstallBackends {
        write_shortcut: create_shortcut,
        desktop_dir: known_desktop_dir,
        programs_dir: known_programs_dir,
    });
}

#[cfg(test)]
pub(super) fn read_shortcut(path: &std::path::Path) -> Result<ShortcutSpec, String> {
    use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
    use windows::Win32::System::Com::STGM_READ;

    let _com = ComGuard::init()?;
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;
    let persist: IPersistFile = link
        .cast()
        .map_err(|e| format!("QueryInterface(IPersistFile) failed: {e}"))?;
    let link_h = HSTRING::from(path.as_os_str());
    unsafe { persist.Load(&link_h, STGM_READ) }
        .map_err(|e| format!("IPersistFile::Load failed: {e}"))?;

    let trim_wide = |buf: &[u16]| -> OsString {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        OsString::from_wide(&buf[..end])
    };

    let mut target_buf = [0u16; 1024];
    let mut find_data = WIN32_FIND_DATAW::default();
    let mut work_buf = [0u16; 1024];
    let mut icon_buf = [0u16; 1024];
    let mut desc_buf = [0u16; 1024];
    let mut args_buf = [0u16; 1024];
    let mut icon_index = 0i32;

    unsafe {
        link.GetPath(&mut target_buf, &mut find_data, 0)
            .map_err(|e| format!("IShellLinkW::GetPath failed: {e}"))?;
        link.GetWorkingDirectory(&mut work_buf)
            .map_err(|e| format!("IShellLinkW::SetWorkingDirectory failed: {e}"))?;
        link.GetIconLocation(&mut icon_buf, &mut icon_index)
            .map_err(|e| format!("IShellLinkW::GetIconLocation failed: {e}"))?;
        link.GetDescription(&mut desc_buf)
            .map_err(|e| format!("IShellLinkW::GetDescription failed: {e}"))?;
        link.GetArguments(&mut args_buf)
            .map_err(|e| format!("IShellLinkW::GetArguments failed: {e}"))?;
    }

    Ok(ShortcutSpec {
        link_path: path.to_path_buf(),
        target_path: PathBuf::from(trim_wide(&target_buf)),
        working_dir: PathBuf::from(trim_wide(&work_buf)),
        icon_path: PathBuf::from(trim_wide(&icon_buf)),
        icon_index,
        description: trim_wide(&desc_buf).to_string_lossy().into_owned(),
        arguments: trim_wide(&args_buf).to_string_lossy().into_owned(),
    })
}
