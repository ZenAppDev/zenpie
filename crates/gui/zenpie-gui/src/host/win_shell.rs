#![expect(
    unsafe_code,
    reason = "Windows COM shell shortcuts and Win32 icon loading call Win32 APIs directly"
)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, HICON, ICON_BIG, ICON_SMALL, LR_DEFAULTCOLOR,
    SM_CXICON, SM_CXSMICON, SYSTEM_METRICS_INDEX, SendMessageW, WM_SETICON,
};
use windows::core::{BOOL, GUID, HSTRING, Interface};
use zenpie_gui_model::win_shortcuts::{ShortcutBackends, ShortcutSpec};

const ICON_VERSION: u32 = 0x0003_0000;
const APP_ICO: &[u8] = include_bytes!("../../icons/icon.ico");

pub(crate) fn pick_ico_frame(ico: &[u8], target: u32) -> Option<(&[u8], i32)> {
    if ico.len() < 6 {
        return None;
    }
    let kind = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if kind != 1 || count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }
    let mut best_ge: Option<(u32, &[u8])> = None;
    let mut largest: Option<(u32, &[u8])> = None;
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
        if dim >= target && best_ge.is_none_or(|(best_dim, _)| dim < best_dim) {
            best_ge = Some((dim, slice));
        }
        if largest.is_none_or(|(max_dim, _)| dim > max_dim) {
            largest = Some((dim, slice));
        }
    }
    best_ge.or(largest).map(|(dim, slice)| (slice, dim as i32))
}

pub(crate) fn enable_per_monitor_dpi_awareness() {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

pub(crate) fn system_icon_px_for_dpi(metric: SYSTEM_METRICS_INDEX, dpi: u32) -> u32 {
    let raw = if dpi > 0 {
        unsafe { GetSystemMetricsForDpi(metric, dpi) }
    } else {
        unsafe { GetSystemMetrics(metric) }
    };
    raw.max(16) as u32
}

pub(crate) fn system_icon_px(metric: SYSTEM_METRICS_INDEX, hwnd: Option<HWND>) -> u32 {
    let dpi = match hwnd {
        Some(h) => {
            let win_dpi = unsafe { GetDpiForWindow(h) };
            if win_dpi > 0 {
                win_dpi
            } else {
                unsafe { GetDpiForSystem() }
            }
        }
        None => unsafe { GetDpiForSystem() },
    };
    system_icon_px_for_dpi(metric, dpi)
}

pub(crate) fn create_app_hicon(target_px: u32) -> Option<HICON> {
    let desired = target_px.max(16) as i32;
    let (slice, _) = pick_ico_frame(APP_ICO, target_px)?;
    unsafe {
        CreateIconFromResourceEx(slice, true, ICON_VERSION, desired, desired, LR_DEFAULTCOLOR)
    }
    .ok()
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
        } else if hr == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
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

fn create_shortcut(spec: &ShortcutSpec) -> Result<(), String> {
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
    let description = HSTRING::from(spec.description.as_str());
    let arguments = HSTRING::from(spec.arguments.as_str());

    unsafe {
        link.SetPath(&target)
            .map_err(|e| format!("SetPath failed: {e}"))?;
        link.SetWorkingDirectory(&working_dir)
            .map_err(|e| format!("SetWorkingDirectory failed: {e}"))?;
        link.SetIconLocation(&icon_path, spec.icon_index)
            .map_err(|e| format!("SetIconLocation failed: {e}"))?;
        link.SetDescription(&description)
            .map_err(|e| format!("SetDescription failed: {e}"))?;
        if !spec.arguments.is_empty() {
            link.SetArguments(&arguments)
                .map_err(|e| format!("SetArguments failed: {e}"))?;
        }
        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("QueryInterface(IPersistFile) failed: {e}"))?;
        let link_path = HSTRING::from(spec.link_path.as_os_str());
        persist
            .Save(&link_path, true)
            .map_err(|e| format!("IPersistFile::Save failed: {e}"))?;
    }
    Ok(())
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    let raw = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    let slice = unsafe { raw.as_wide() };
    let path = PathBuf::from(OsString::from_wide(slice));
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    Some(path)
}

fn desktop_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop)
}

fn programs_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs)
}

pub(crate) fn apply_window_chrome(hwnd_raw: *mut std::ffi::c_void, is_dark: bool) {
    let hwnd = HWND(hwnd_raw);
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };
    let dark = BOOL::from(is_dark);
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
    };
    let big_px = system_icon_px(SM_CXICON, Some(hwnd)).max(32);
    if let Some(big) = create_app_hicon(big_px) {
        unsafe {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
        }
    }
    let small_px = system_icon_px(SM_CXSMICON, Some(hwnd)).max(16);
    if let Some(small) = create_app_hicon(small_px) {
        unsafe {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
    }
}

pub(crate) fn register_shortcut_backends() {
    zenpie_gui_model::win_shortcuts::register_backends(ShortcutBackends {
        write_shortcut: create_shortcut,
        desktop_dir,
        programs_dir,
    });
}
