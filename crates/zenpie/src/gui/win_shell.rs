#![expect(
    unsafe_code,
    reason = "Windows 快捷方式与已知目录需调用纯 Rust COM（IShellLinkW/IPersistFile）与 SHGetKnownFolderPath，零 powershell 弹窗且零 C 依赖"
)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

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

pub(crate) fn register_backends() {
    zenpie_desktop::win_install::register_install_backends(InstallBackends {
        write_shortcut: create_shortcut,
        desktop_dir: known_desktop_dir,
        programs_dir: known_programs_dir,
    });
}
