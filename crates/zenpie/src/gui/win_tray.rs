#![expect(
    unsafe_code,
    reason = "Windows 通知区域托盘图标直接调用已启用的 windows::Win32::UI::Shell::Shell_NotifyIconW 与弹出菜单 API，零新增 Cargo 依赖"
)]

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;

use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON,
    IMAGE_FLAGS, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
    WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

use super::{TrayAction, win_icon};

const TRAY_CALLBACK_MSG: u32 = WM_APP + 1;
const TRAY_ICON_UID: u32 = 1;
const MENU_ID_SHOW: usize = 1001;
const MENU_ID_QUIT: usize = 1002;

static WIN_TRAY_SENDER: OnceLock<Mutex<Option<UnboundedSender<TrayAction>>>> = OnceLock::new();

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn send_action(action: TrayAction) {
    if let Some(lock) = WIN_TRAY_SENDER.get()
        && let Ok(guard) = lock.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(action);
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    let show_label = to_wide("显示 ZenPie 主窗口");
    let quit_label = to_wide("退出 ZenPie");
    let _ = unsafe { AppendMenuW(menu, MF_STRING, MENU_ID_SHOW, PCWSTR(show_label.as_ptr())) };
    let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
    let _ = unsafe { AppendMenuW(menu, MF_STRING, MENU_ID_QUIT, PCWSTR(quit_label.as_ptr())) };

    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        let _ = unsafe { SetForegroundWindow(hwnd) };
        let cmd = unsafe {
            TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            )
        };
        let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
        match cmd.0 as usize {
            MENU_ID_SHOW => send_action(TrayAction::ShowMainWindow),
            MENU_ID_QUIT => send_action(TrayAction::Quit),
            _ => {}
        }
    }
    let _ = unsafe { DestroyMenu(menu) };
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        TRAY_CALLBACK_MSG => {
            let event = (lparam.0 & 0xFFFF) as u32;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => send_action(TrayAction::ShowMainWindow),
                WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_context_menu(hwnd) },
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(crate) struct WinTray {
    hwnd_raw: usize,
    thread: Option<JoinHandle<()>>,
}

impl WinTray {
    /// 在独立 Win32 消息线程上注册 `Shell_NotifyIconW` 托盘图标与右键菜单；失败时返回 `None`。
    pub(crate) fn install(tx: UnboundedSender<TrayAction>) -> Option<Self> {
        let sender_slot = WIN_TRAY_SENDER.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = sender_slot.lock() {
            *guard = Some(tx);
        }

        let (ready_tx, ready_rx) = mpsc::channel::<Option<usize>>();
        let thread = std::thread::Builder::new()
            .name("zenpie-win-tray".into())
            .spawn(move || {
                let class_name = to_wide("ZenPieTrayHiddenWindow");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(tray_wnd_proc),
                    hInstance: HINSTANCE::default(),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                let _ = unsafe { RegisterClassW(&wc) };

                let title = to_wide("ZenPie Tray");
                let Ok(hwnd) = (unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        PCWSTR(class_name.as_ptr()),
                        PCWSTR(title.as_ptr()),
                        WS_OVERLAPPED,
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        None,
                        None::<*const c_void>,
                    )
                }) else {
                    let _ = ready_tx.send(None);
                    return;
                };

                let hicon: HICON = win_icon::pick_ico_frame(win_icon::APP_ICO, 32)
                    .and_then(|(slice, dim)| unsafe {
                        CreateIconFromResourceEx(
                            slice,
                            true,
                            win_icon::ICON_VERSION,
                            dim,
                            dim,
                            IMAGE_FLAGS(0),
                        )
                        .ok()
                    })
                    .unwrap_or_default();

                let mut nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: TRAY_ICON_UID,
                    uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                    uCallbackMessage: TRAY_CALLBACK_MSG,
                    hIcon: hicon,
                    ..Default::default()
                };
                let tip: Vec<u16> = "ZenPie".encode_utf16().collect();
                for (dst, src) in nid.szTip.iter_mut().zip(tip.iter()) {
                    *dst = *src;
                }

                if !unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
                    if !hicon.is_invalid() {
                        let _ = unsafe { DestroyIcon(hicon) };
                    }
                    let _ = unsafe { DestroyWindow(hwnd) };
                    let _ = ready_tx.send(None);
                    return;
                }

                let _ = ready_tx.send(Some(hwnd.0 as usize));

                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    let _ = unsafe { TranslateMessage(&msg) };
                    let _ = unsafe { DispatchMessageW(&msg) };
                }

                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
                if !hicon.is_invalid() {
                    let _ = unsafe { DestroyIcon(hicon) };
                }
            })
            .ok()?;

        match ready_rx.recv() {
            Ok(Some(hwnd_raw)) if hwnd_raw != 0 => Some(Self {
                hwnd_raw,
                thread: Some(thread),
            }),
            _ => {
                let _ = thread.join();
                None
            }
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(lock) = WIN_TRAY_SENDER.get()
            && let Ok(mut guard) = lock.lock()
        {
            *guard = None;
        }
        if self.hwnd_raw != 0 {
            let hwnd = HWND(self.hwnd_raw as *mut c_void);
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            self.hwnd_raw = 0;
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for WinTray {
    fn drop(&mut self) {
        self.shutdown();
    }
}
