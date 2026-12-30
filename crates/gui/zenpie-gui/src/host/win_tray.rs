#![expect(
    unsafe_code,
    reason = "Windows 原生系统托盘直接调用 Shell_NotifyIconW 与弹出菜单，实现轻量常驻托盘并按需拉起 zenpie-gui"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON, IDI_APPLICATION, LoadIconW,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use super::process_link::{open_main_window_async, quit_gui_async};
use super::single_instance::{TrayCommand, acquire_tray_instance};

const TRAY_MSG: u32 = WM_APP + 1;
const WM_TRAY_IPC_WAKE: u32 = WM_APP + 2;
const CMD_OPEN: usize = 1001;
const CMD_LIVE: usize = 1002;
const CMD_CHECK_UPDATE: usize = 1003;
const CMD_SETTINGS: usize = 1004;
const CMD_RESTART_GATEWAY: usize = 1005;
const CMD_OPEN_LOGS: usize = 1006;
const CMD_QUIT_GUI: usize = 1007;
const CMD_QUIT_ALL: usize = 1008;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

struct TrayCtx {
    home: Option<PathBuf>,
    dirs: zenpie_x::dirs::Dirs,
    hicon: HICON,
    owns_icon: bool,
    cmd_rx: UnboundedReceiver<TrayCommand>,
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_local_gateway_running(state_dir: &Path) -> bool {
    let Ok(bytes) = std::fs::read(state_dir.join("running.json")) else {
        return false;
    };
    let Ok(val) = zenpie_x::json::from_slice::<zenpie_x::json::Value>(&bytes) else {
        return false;
    };
    val.get("pid")
        .and_then(zenpie_x::json::Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .is_some_and(zenpie_x::ota::replace::is_pid_alive)
}

fn restart_local_gateway_async(dirs: zenpie_x::dirs::Dirs, home: Option<PathBuf>) {
    let _ = std::thread::Builder::new()
        .name("zenpie-tray-restart-gw".into())
        .spawn(move || {
            let _ = zenpie_gui_model::daemonctl::stop_local_daemon_blocking(
                &dirs.runtime,
                None,
                Duration::from_secs(5),
            );
            if let Some(bin) = zenpie_gui_model::daemonctl::DaemonCtl::locate_binary(&dirs, None) {
                let mut opts = zenpie_gui_model::daemonctl::DaemonOptions::new(bin);
                opts.home = home;
                let _ = zenpie_gui_model::daemonctl::block_on_current_thread(
                    zenpie_gui_model::daemonctl::DaemonCtl::start(&opts),
                );
            }
        });
}

fn open_logs_async(logs_dir: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("zenpie-tray-open-logs".into())
        .spawn(move || {
            let _ = std::fs::create_dir_all(&logs_dir);
            let _ = zenpie_x::process::open_path_in_file_manager(&logs_dir);
        });
}

fn fill_tip(buf: &mut [u16; 128], tip: &str) {
    let encoded: Vec<u16> = tip.encode_utf16().take(127).collect();
    buf.fill(0);
    buf[..encoded.len()].copy_from_slice(&encoded);
}

fn load_tray_hicon(dpi: Option<u32>) -> (HICON, bool) {
    let sm_icon = match dpi {
        Some(d) => super::win_shell::system_icon_px_for_dpi(SM_CXSMICON, d),
        None => super::win_shell::system_icon_px(SM_CXSMICON, None),
    };
    match super::win_shell::create_app_hicon(sm_icon) {
        Some(h) => (h, true),
        None => (
            unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default(),
            false,
        ),
    }
}

fn refresh_tray_hicon(ctx: &mut TrayCtx, dpi: Option<u32>) {
    let (next, owns_next) = load_tray_hicon(dpi);
    if ctx.owns_icon {
        unsafe {
            let _ = DestroyIcon(ctx.hicon);
        }
    }
    ctx.hicon = next;
    ctx.owns_icon = owns_next;
}

fn add_notify_icon(hwnd: HWND, hicon: HICON) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: TRAY_MSG,
        hIcon: hicon,
        ..Default::default()
    };
    fill_tip(
        &mut nid.szTip,
        concat!("ZenPie v", env!("CARGO_PKG_VERSION")),
    );
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
    }
}

fn modify_notify_icon(hwnd: HWND, hicon: HICON) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON,
        hIcon: hicon,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn delete_notify_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn show_context_menu(hwnd: HWND, gateway_running: bool) -> usize {
    let header_text = if gateway_running {
        concat!("ZenPie v", env!("CARGO_PKG_VERSION"), "  ·  网关运行中")
    } else {
        concat!("ZenPie v", env!("CARGO_PKG_VERSION"), "  ·  网关未运行")
    };
    let header_wide = wide_null(header_text);
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };
        let _ = AppendMenuW(
            menu,
            MF_STRING | MF_GRAYED,
            0,
            PCWSTR::from_raw(header_wide.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN, w!("打开 ZenPie"));
        let _ = SetMenuDefaultItem(menu, CMD_OPEN as u32, 0);
        let _ = AppendMenuW(menu, MF_STRING, CMD_LIVE, w!("实时流量"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_CHECK_UPDATE, w!("检查更新…"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_SETTINGS, w!("本机设置…"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_RESTART_GATEWAY,
            if gateway_running {
                w!("重启后台网关")
            } else {
                w!("启动后台网关")
            },
        );
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_LOGS, w!("打开日志目录"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT_GUI, w!("仅关闭主窗口"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT_ALL, w!("完全退出 ZenPie"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        cmd.0 as usize
    }
}

fn drain_ipc_commands(hwnd: HWND, ctx: &mut TrayCtx) {
    if let Ok(cmd) = ctx.cmd_rx.try_recv() {
        match cmd {
            TrayCommand::Quit | TrayCommand::QuiesceForUpdate => {
                delete_notify_icon(hwnd);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_msg = TASKBAR_CREATED_MSG.load(Ordering::Acquire);
    let ptr = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as *mut TrayCtx;

    if taskbar_msg != 0 && msg == taskbar_msg && !ptr.is_null() {
        let ctx = unsafe { &mut *ptr };
        refresh_tray_hicon(ctx, None);
        add_notify_icon(hwnd, ctx.hicon);
        return LRESULT(0);
    }

    match msg {
        WM_DPICHANGED => {
            if !ptr.is_null() {
                let ctx = unsafe { &mut *ptr };
                let dpi = (wparam.0 & 0xFFFF) as u32;
                refresh_tray_hicon(ctx, (dpi > 0).then_some(dpi));
                modify_notify_icon(hwnd, ctx.hicon);
            }
            LRESULT(0)
        }
        WM_TRAY_IPC_WAKE => {
            if !ptr.is_null() {
                let ctx = unsafe { &mut *ptr };
                drain_ipc_commands(hwnd, ctx);
            }
            LRESULT(0)
        }
        TRAY_MSG => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if !ptr.is_null() {
                let ctx = unsafe { &*ptr };
                match ev {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_SELECT | NIN_KEYSELECT => {
                        open_main_window_async(
                            ctx.home.clone(),
                            ctx.dirs.runtime.clone(),
                            None,
                            None,
                            None,
                        );
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        let gw_running = is_local_gateway_running(&ctx.dirs.state);
                        match show_context_menu(hwnd, gw_running) {
                            CMD_OPEN => {
                                open_main_window_async(
                                    ctx.home.clone(),
                                    ctx.dirs.runtime.clone(),
                                    None,
                                    None,
                                    None,
                                );
                            }
                            CMD_LIVE => {
                                open_main_window_async(
                                    ctx.home.clone(),
                                    ctx.dirs.runtime.clone(),
                                    Some("live".into()),
                                    None,
                                    None,
                                );
                            }
                            CMD_CHECK_UPDATE => {
                                open_main_window_async(
                                    ctx.home.clone(),
                                    ctx.dirs.runtime.clone(),
                                    Some("update".into()),
                                    None,
                                    None,
                                );
                            }
                            CMD_SETTINGS => {
                                open_main_window_async(
                                    ctx.home.clone(),
                                    ctx.dirs.runtime.clone(),
                                    Some("settings:general".into()),
                                    None,
                                    None,
                                );
                            }
                            CMD_RESTART_GATEWAY => {
                                restart_local_gateway_async(ctx.dirs.clone(), ctx.home.clone());
                            }
                            CMD_OPEN_LOGS => {
                                open_logs_async(ctx.dirs.logs.clone());
                            }
                            CMD_QUIT_GUI => {
                                quit_gui_async(ctx.dirs.runtime.clone());
                            }
                            CMD_QUIT_ALL => {
                                quit_gui_async(ctx.dirs.runtime.clone());
                                let rt = ctx.dirs.runtime.clone();
                                let _ = std::thread::spawn(move || {
                                    let _ = zenpie_gui_model::daemonctl::stop_local_daemon_blocking(
                                        &rt,
                                        None,
                                        Duration::from_secs(5),
                                    );
                                });
                                delete_notify_icon(hwnd);
                                unsafe {
                                    let _ = DestroyWindow(hwnd);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => LRESULT(0),
        WM_DESTROY => {
            delete_notify_icon(hwnd);
            TRAY_HWND.store(0, Ordering::Release);
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(crate) fn run_windows_tray(home: Option<PathBuf>) {
    let dirs = match home.as_deref() {
        Some(h) => Ok(zenpie_x::dirs::Dirs::under(h)),
        None => zenpie_x::dirs::Dirs::resolve(None),
    };
    let Ok(dirs) = dirs else {
        return;
    };

    let (cmd_tx, cmd_rx) = unbounded_channel();
    let wake = Arc::new(|| {
        let raw = TRAY_HWND.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut std::ffi::c_void)),
                    WM_TRAY_IPC_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });

    let _guard = match acquire_tray_instance(&dirs.runtime, &cmd_tx, wake) {
        Ok(Some(g)) => g,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(error = %e, "Windows 托盘单实例锁获取失败");
            return;
        }
    };

    if let Ok(exe) = std::env::current_exe()
        && matches!(
            zenpie_gui_model::updater::DesktopUpdater::startup_reconcile(
                &dirs,
                &exe,
                env!("CARGO_PKG_VERSION"),
                true,
            ),
            zenpie_x::ota::PendingUpdate::Armed(_)
        )
    {
        drop(_guard);
        return;
    }

    super::win_shell::enable_per_monitor_dpi_awareness();
    let (hicon, owns_icon) = load_tray_hicon(None);

    TASKBAR_CREATED_MSG.store(
        unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
        Ordering::Release,
    );

    let class_name = w!("ZenPieTrayWindowClass");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            w!("ZenPie Tray"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }) else {
        if owns_icon {
            unsafe {
                let _ = DestroyIcon(hicon);
            }
        }
        return;
    };

    let mut ctx = Box::new(TrayCtx {
        home,
        dirs,
        hicon,
        owns_icon,
        cmd_rx,
    });
    let ctx_ptr = (&mut *ctx) as *mut TrayCtx as isize;
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ctx_ptr,
        );
    }
    TRAY_HWND.store(hwnd.0 as isize, Ordering::Release);
    add_notify_icon(hwnd, hicon);

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if ctx.owns_icon {
        unsafe {
            let _ = DestroyIcon(ctx.hicon);
        }
    }
}
