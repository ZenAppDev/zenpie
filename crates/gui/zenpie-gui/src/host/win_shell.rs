#![expect(
    unsafe_code,
    reason = "Windows COM shell shortcuts and Win32 icon loading call Win32 APIs directly"
)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use desktop_model::win_shortcuts::{ShortcutBackends, ShortcutSpec};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, HICON, LR_DEFAULTCOLOR,
};
use windows::core::{GUID, HSTRING, Interface};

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

pub(crate) fn create_app_hicon(target_px: u32) -> Option<HICON> {
    let (slice, dim) = pick_ico_frame(APP_ICO, target_px)?;
    unsafe { CreateIconFromResourceEx(slice, true, ICON_VERSION, dim, dim, LR_DEFAULTCOLOR) }.ok()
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

pub(crate) fn register_shortcut_backends() {
    desktop_model::win_shortcuts::register_backends(ShortcutBackends {
        write_shortcut: create_shortcut,
        desktop_dir,
        programs_dir,
    });
}
