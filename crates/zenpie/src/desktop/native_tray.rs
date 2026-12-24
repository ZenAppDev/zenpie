use std::sync::Mutex;
use std::time::Instant;

use cpui::Waker;
use zenpie_desktop::tray::{
    PopoverAnchorEdge, RectF, TrayAnchor, TrayStatusSummary, resolve_anchor, tray_tooltip,
};
use zenpie_desktop::ui::tray_icon_template;

#[cfg(any(windows, test))]
const WIN_TRAY_DARK_INK: [u8; 3] = [0x14, 0x16, 0x1A];
#[cfg(any(windows, test))]
const WIN_TRAY_LIGHT_INK: [u8; 3] = [0xFF, 0xFF, 0xFF];

#[cfg(any(windows, test))]
fn tint_template_rgba(rgba: &[u8], rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        if px[3] == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], px[3]]);
        }
    }
    out
}

static LAST_TRAY_CLICK: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq)]
pub(super) enum NativeTrayEvent {
    Primary(Option<(f64, f64, f64, f64)>),
    #[cfg(windows)]
    ContextMenu(Option<(f64, f64, f64, f64)>),
    #[cfg(windows)]
    OpenMain,
}

pub(super) fn note_tray_click() {
    if let Ok(mut last_click) = LAST_TRAY_CLICK.lock() {
        *last_click = Some(Instant::now());
    }
}

pub(super) fn should_show_main_on_reopen() -> bool {
    let last_click_elapsed = LAST_TRAY_CLICK
        .lock()
        .ok()
        .and_then(|last_click| last_click.as_ref().map(Instant::elapsed));
    zenpie_desktop::tray::should_show_main_on_reopen(last_click_elapsed)
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows 托盘图标需调用 Shell_NotifyIconW 与 Shell_NotifyIconGetRect，实现左键 440px 浮窗、右键 248px CPUI 自绘菜单，彻底规避 Win32 原生菜单深色对比度异常"
)]
mod platform {
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Arc, Mutex, Once};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use cpui::{Bitmap, Waker};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject, HGDIOBJ, RGBQUAD,
    };
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
        Shell_NotifyIconGetRect, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, CW_USEDEFAULT, ChangeWindowMessageFilterEx, CreateIconIndirect,
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, FindWindowW,
        GWLP_USERDATA, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON, ICONINFO, MSG,
        MSGFLT_ALLOW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
        SM_CXSMICON, SetWindowLongPtrW, TranslateMessage, WM_APP, WM_CONTEXTMENU, WM_DESTROY,
        WM_LBUTTONDBLCLK, WM_NCCREATE, WM_SETTINGCHANGE, WNDCLASSW, WS_EX_TOOLWINDOW,
        WS_OVERLAPPED,
    };
    use windows::core::{PCWSTR, w};

    use super::{NativeTrayEvent, WIN_TRAY_DARK_INK, WIN_TRAY_LIGHT_INK, tint_template_rgba};

    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
    const NOTIFY: u32 = WM_APP;
    const COMMAND: u32 = WM_APP + 1;
    const TRAY_ICON_UID: u32 = 1;
    const TIP_LEN: usize = 128;
    const WAIT_TIMEOUT: Duration = Duration::from_secs(10);
    pub(super) const DBLCLK_SUPPRESS_WINDOW: Duration = Duration::from_millis(400);
    const UOI_FLAGS: i32 = 1;
    const WSF_VISIBLE: u32 = 1;
    const HKEY_CURRENT_USER: *mut c_void = (-2_147_483_647_i32 as isize) as *mut c_void;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    const TASKBAR: PCWSTR = w!("Shell_TrayWnd");
    const CLASS: PCWSTR = w!("ZenPieTrayWindow");
    const PERSONALIZE_SUBKEY: PCWSTR =
        w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    const SYSTEM_LIGHT_THEME_VALUE: PCWSTR = w!("SystemUsesLightTheme");

    #[repr(C)]
    #[derive(Default)]
    struct UserObjectFlags {
        inherit: i32,
        reserved: i32,
        flags: u32,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: *mut c_void,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            reg_type: *mut u32,
            data: *mut c_void,
            data_len: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetProcessWindowStation() -> *mut c_void;
        fn GetUserObjectInformationW(
            obj: *mut c_void,
            index: i32,
            info: *mut c_void,
            len: u32,
            needed: *mut u32,
        ) -> i32;
    }

    #[derive(Default)]
    pub(super) struct EventQueue {
        events: VecDeque<NativeTrayEvent>,
        last_dblclk: Option<Instant>,
    }

    impl EventQueue {
        pub(super) fn push_primary(
            &mut self,
            rect: Option<(f64, f64, f64, f64)>,
            now: Instant,
        ) -> bool {
            if self
                .last_dblclk
                .is_some_and(|at| now.saturating_duration_since(at) < DBLCLK_SUPPRESS_WINDOW)
            {
                return false;
            }
            self.events.push_back(NativeTrayEvent::Primary(rect));
            true
        }

        pub(super) fn push_double_click(&mut self, now: Instant) {
            self.events
                .retain(|ev| !matches!(ev, NativeTrayEvent::Primary(_)));
            self.last_dblclk = Some(now);
            self.events.push_back(NativeTrayEvent::OpenMain);
        }

        pub(super) fn push_context_menu(&mut self, rect: Option<(f64, f64, f64, f64)>) {
            self.events.push_back(NativeTrayEvent::ContextMenu(rect));
        }

        pub(super) fn drain(&mut self) -> Vec<NativeTrayEvent> {
            self.events.drain(..).collect()
        }
    }

    struct Mailbox {
        queue: Mutex<EventQueue>,
        waker: Waker,
    }

    impl Mailbox {
        fn new(waker: Waker) -> Self {
            Self {
                queue: Mutex::new(EventQueue::default()),
                waker,
            }
        }

        fn push_primary(&self, rect: Option<(f64, f64, f64, f64)>, now: Instant) {
            let pushed = self
                .queue
                .lock()
                .map(|mut q| q.push_primary(rect, now))
                .unwrap_or(false);
            if pushed {
                self.waker.wake();
            }
        }

        fn push_double_click(&self, now: Instant) {
            if let Ok(mut q) = self.queue.lock() {
                q.push_double_click(now);
            }
            self.waker.wake();
        }

        fn push_context_menu(&self, rect: Option<(f64, f64, f64, f64)>) {
            if let Ok(mut q) = self.queue.lock() {
                q.push_context_menu(rect);
            }
            self.waker.wake();
        }

        fn drain(&self) -> Vec<NativeTrayEvent> {
            self.queue.lock().map(|mut q| q.drain()).unwrap_or_default()
        }
    }

    enum Command {
        Tooltip(String),
        Stop,
    }

    struct TrayWindow {
        mailbox: Arc<Mailbox>,
        taskbar_created: u32,
        source: Bitmap,
        icon: HICON,
        light_taskbar: bool,
        tip: String,
        added: bool,
    }

    pub(super) struct NativeTray {
        window: isize,
        mailbox: Arc<Mailbox>,
        thread: Option<JoinHandle<()>>,
    }

    impl NativeTray {
        pub(super) fn create(icon: &Bitmap, tooltip: &str, waker: Waker) -> Result<Self, String> {
            if !interactive_desktop() {
                return Err("当前进程无交互式桌面会话，无法创建系统托盘图标".into());
            }
            let mailbox = Arc::new(Mailbox::new(waker));
            let mailbox_bg = Arc::clone(&mailbox);
            let icon_bg = icon.clone();
            let tip_bg = tooltip.to_string();
            let (ready_tx, ready_rx) = mpsc::channel();
            let thread = thread::Builder::new()
                .name("zenpie-tray".into())
                .spawn(move || run_tray_loop(mailbox_bg, icon_bg, tip_bg, &ready_tx))
                .map_err(|e| format!("创建系统托盘线程失败：{e}"))?;

            match ready_rx.recv_timeout(WAIT_TIMEOUT) {
                Ok(Ok(window)) => Ok(Self {
                    window,
                    mailbox,
                    thread: Some(thread),
                }),
                Ok(Err(err)) => {
                    let _ = thread.join();
                    Err(err)
                }
                Err(err) => Err(format!("等待系统托盘线程就绪超时：{err}")),
            }
        }

        pub(super) fn set_tooltip(&self, tooltip: &str) {
            self.send(Command::Tooltip(tooltip.to_string()));
        }

        pub(super) fn drain_events(&self) -> Vec<NativeTrayEvent> {
            self.mailbox.drain()
        }

        fn send(&self, cmd: Command) {
            let ptr = Box::into_raw(Box::new(cmd));
            let posted = unsafe {
                PostMessageW(
                    Some(HWND(self.window as *mut c_void)),
                    COMMAND,
                    WPARAM(0),
                    LPARAM(ptr as isize),
                )
            };
            if posted.is_err() {
                drop(unsafe { Box::from_raw(ptr) });
            }
        }
    }

    impl Drop for NativeTray {
        fn drop(&mut self) {
            self.send(Command::Stop);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn interactive_desktop() -> bool {
        let mut flags = UserObjectFlags::default();
        unsafe {
            let station = GetProcessWindowStation();
            if station.is_null() {
                return false;
            }
            let ok = GetUserObjectInformationW(
                station,
                UOI_FLAGS,
                (&raw mut flags).cast::<c_void>(),
                std::mem::size_of::<UserObjectFlags>() as u32,
                std::ptr::null_mut(),
            );
            ok != 0 && (flags.flags & WSF_VISIBLE) != 0
        }
    }

    fn run_tray_loop(
        mailbox: Arc<Mailbox>,
        icon: Bitmap,
        tip: String,
        ready: &Sender<Result<isize, String>>,
    ) {
        let hwnd = match create_tray_window(mailbox, icon, tip) {
            Ok(hwnd) => hwnd,
            Err(err) => {
                let _ = ready.send(Err(err));
                return;
            }
        };
        let _ = ready.send(Ok(hwnd.0 as isize));
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn create_tray_window(
        mailbox: Arc<Mailbox>,
        icon: Bitmap,
        tip: String,
    ) -> Result<HWND, String> {
        static CLASS_MADE: Once = Once::new();
        let hinst = HINSTANCE(unsafe { GetModuleHandleW(std::ptr::null()) });
        if hinst.is_invalid() {
            return Err("获取当前模块句柄失败".into());
        }
        CLASS_MADE.call_once(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(tray_proc),
                hInstance: hinst,
                lpszClassName: CLASS,
                ..WNDCLASSW::default()
            };
            unsafe { RegisterClassW(&class) };
        });

        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let light_taskbar = is_taskbar_light();
        let hicon = build_tray_hicon(&icon, light_taskbar);
        let state = Box::new(TrayWindow {
            mailbox,
            taskbar_created,
            source: icon,
            icon: hicon,
            light_taskbar,
            tip,
            added: false,
        });
        let ptr = Box::into_raw(state);

        let handle = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!(""),
                WS_OVERLAPPED,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                0,
                0,
                None,
                None,
                Some(hinst),
                Some(ptr.cast::<c_void>()),
            )
        };
        let hwnd = match handle {
            Ok(hwnd) => hwnd,
            Err(err) => {
                let state = unsafe { Box::from_raw(ptr) };
                if !state.icon.is_invalid() {
                    let _ = unsafe { DestroyIcon(state.icon) };
                }
                return Err(format!("创建系统托盘消息窗口失败：{err}"));
            }
        };

        unsafe {
            let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
        }

        let window = unsafe { &mut *ptr };
        if let Err(err) = add_notify_icon(hwnd, window) {
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err(err);
        }
        Ok(hwnd)
    }

    fn notify_data(hwnd: HWND, window: &TrayWindow) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: NOTIFY,
            hIcon: window.icon,
            ..NOTIFYICONDATAW::default()
        };
        for (slot, unit) in data
            .szTip
            .iter_mut()
            .zip(window.tip.encode_utf16().take(TIP_LEN - 1))
        {
            *slot = unit;
        }
        data
    }

    fn add_notify_icon(hwnd: HWND, window: &mut TrayWindow) -> Result<(), String> {
        let mut data = notify_data(hwnd, window);
        if unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) };
            window.added = true;
            return Ok(());
        }
        let taskbar = unsafe { FindWindowW(TASKBAR, PCWSTR::null()) };
        if taskbar.is_ok() {
            Err("Windows 通知区域拒绝添加托盘图标".into())
        } else {
            Ok(())
        }
    }

    fn query_icon_physical_rect(hwnd: HWND, wparam: WPARAM) -> Option<(f64, f64, f64, f64)> {
        let ident = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_UID,
            ..NOTIFYICONIDENTIFIER::default()
        };
        if let Ok(rect) = unsafe { Shell_NotifyIconGetRect(&ident) } {
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            if w > 0 && h > 0 {
                return Some((
                    f64::from(rect.left),
                    f64::from(rect.top),
                    f64::from(w),
                    f64::from(h),
                ));
            }
        }
        let x = i32::from((wparam.0 & 0xffff) as u16 as i16);
        let y = i32::from(((wparam.0 >> 16) & 0xffff) as u16 as i16);
        if x != 0 || y != 0 {
            let icon_px = f64::from(unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16));
            Some((
                f64::from(x) - icon_px * 0.5,
                f64::from(y) - icon_px * 0.5,
                icon_px,
                icon_px,
            ))
        } else {
            None
        }
    }

    extern "system" fn tray_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_NCCREATE {
            unsafe {
                let create = lparam.0 as *const CREATESTRUCTW;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*create).lpCreateParams as isize);
            }
        }
        let window =
            unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayWindow).as_mut() };
        let Some(window) = window else {
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        };
        match message {
            NOTIFY => {
                let event = (lparam.0 & 0xffff) as u32;
                match event {
                    NIN_SELECT | NIN_KEYSELECT => {
                        super::super::win_tray_anchor::allow_foreground_for_self();
                        let rect = query_icon_physical_rect(hwnd, wparam);
                        window.mailbox.push_primary(rect, Instant::now());
                    }
                    WM_CONTEXTMENU => {
                        super::super::win_tray_anchor::allow_foreground_for_self();
                        let rect = query_icon_physical_rect(hwnd, wparam);
                        window.mailbox.push_context_menu(rect);
                    }
                    WM_LBUTTONDBLCLK => {
                        super::super::win_tray_anchor::allow_foreground_for_self();
                        window.mailbox.push_double_click(Instant::now());
                    }
                    _ => {}
                }
            }
            COMMAND => {
                let cmd = *unsafe { Box::from_raw(lparam.0 as *mut Command) };
                match cmd {
                    Command::Tooltip(tip) => {
                        window.tip = tip;
                        if window.added {
                            let data = notify_data(hwnd, window);
                            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
                        }
                    }
                    Command::Stop => {
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                }
            }
            WM_DESTROY => {
                let data = notify_data(hwnd, window);
                unsafe {
                    if window.added {
                        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                    }
                    if !window.icon.is_invalid() {
                        let _ = DestroyIcon(window.icon);
                    }
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(std::ptr::from_mut(window)));
                    PostQuitMessage(0);
                }
            }
            WM_SETTINGCHANGE => {
                let light = is_taskbar_light();
                if light != window.light_taskbar {
                    window.light_taskbar = light;
                    if !window.icon.is_invalid() {
                        let _ = unsafe { DestroyIcon(window.icon) };
                    }
                    window.icon = build_tray_hicon(&window.source, light);
                    if window.added {
                        let data = notify_data(hwnd, window);
                        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
                    }
                }
            }
            _ if message == window.taskbar_created => {
                window.added = false;
                window.light_taskbar = is_taskbar_light();
                if !window.icon.is_invalid() {
                    let _ = unsafe { DestroyIcon(window.icon) };
                }
                window.icon = build_tray_hicon(&window.source, window.light_taskbar);
                let _ = add_notify_icon(hwnd, window);
            }
            _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
        LRESULT(0)
    }

    pub(super) fn scale_rgba_box(src: &[u8], src_w: u32, src_h: u32, dst_size: u32) -> Vec<u8> {
        let mut out = vec![0u8; (dst_size * dst_size * 4) as usize];
        let needed = (src_w as usize)
            .saturating_mul(src_h as usize)
            .saturating_mul(4);
        if src_w == 0 || src_h == 0 || dst_size == 0 || src.len() < needed {
            return out;
        }
        for dy in 0..dst_size {
            let y0 = (dy as f32) * (src_h as f32) / (dst_size as f32);
            let y1 = ((dy + 1) as f32) * (src_h as f32) / (dst_size as f32);
            let iy0 = (y0.floor() as u32).min(src_h - 1);
            let iy1 = (y1.ceil() as u32).clamp(iy0 + 1, src_h);
            for dx in 0..dst_size {
                let x0 = (dx as f32) * (src_w as f32) / (dst_size as f32);
                let x1 = ((dx + 1) as f32) * (src_w as f32) / (dst_size as f32);
                let ix0 = (x0.floor() as u32).min(src_w - 1);
                let ix1 = (x1.ceil() as u32).clamp(ix0 + 1, src_w);
                let mut sum_r = 0.0f32;
                let mut sum_g = 0.0f32;
                let mut sum_b = 0.0f32;
                let mut sum_a = 0.0f32;
                let mut count = 0.0f32;
                for sy in iy0..iy1 {
                    for sx in ix0..ix1 {
                        let off = ((sy * src_w + sx) * 4) as usize;
                        let a = f32::from(src[off + 3]) / 255.0;
                        sum_r += f32::from(src[off]) * a;
                        sum_g += f32::from(src[off + 1]) * a;
                        sum_b += f32::from(src[off + 2]) * a;
                        sum_a += a;
                        count += 1.0;
                    }
                }
                let dst_off = ((dy * dst_size + dx) * 4) as usize;
                let avg_a = if count > 0.0 { sum_a / count } else { 0.0 };
                if sum_a > 1e-6 {
                    out[dst_off] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                    out[dst_off + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                    out[dst_off + 2] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                }
                out[dst_off + 3] = (avg_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        out
    }

    fn is_taskbar_light() -> bool {
        let mut value = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PERSONALIZE_SUBKEY.as_ptr(),
                SYSTEM_LIGHT_THEME_VALUE.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&raw mut value).cast::<c_void>(),
                &raw mut len,
            )
        };
        status == 0 && value != 0
    }

    fn build_tray_hicon(icon: &Bitmap, light_taskbar: bool) -> HICON {
        let size = u32::try_from(unsafe { GetSystemMetrics(SM_CXSMICON) })
            .unwrap_or(16)
            .max(16);
        let (src_w, src_h) = icon.size();
        let scaled = scale_rgba_box(icon.rgba(), src_w, src_h, size);
        let ink = if light_taskbar {
            WIN_TRAY_DARK_INK
        } else {
            WIN_TRAY_LIGHT_INK
        };
        let rgba = tint_template_rgba(&scaled, ink);
        let header = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..BITMAPINFOHEADER::default()
        };
        let info = BITMAPINFO {
            bmiHeader: header,
            bmiColors: [RGBQUAD::default()],
        };
        unsafe {
            let mut bits = std::ptr::null_mut();
            let Ok(color) = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                return HICON::default();
            };
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(color.0));
                return HICON::default();
            }
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), rgba.len());
            for (to, from) in pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(rgba.as_chunks::<4>().0)
            {
                to.copy_from_slice(&[from[2], from[1], from[0], from[3]]);
            }
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
            let icon_info = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: color,
            };
            let hicon = CreateIconIndirect(&icon_info).unwrap_or_default();
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            hicon
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use cpui::{Bitmap, Waker};
    use cpui_desktop::{Tray, TrayEvent as CpuiTrayEvent};

    use super::NativeTrayEvent;

    pub(super) struct NativeTray {
        tray: Tray,
    }

    impl NativeTray {
        pub(super) fn create(icon: &Bitmap, tooltip: &str, waker: Waker) -> Result<Self, String> {
            let tray = Tray::new("dev.zenpie.desktop", icon)
                .map_err(|e| format!("初始化系统托盘图标失败：{e}"))?;
            tray.wake_with(waker);
            tray.set_tooltip(tooltip);
            Ok(Self { tray })
        }

        pub(super) fn set_tooltip(&self, tooltip: &str) {
            self.tray.set_tooltip(tooltip);
        }

        pub(super) fn drain_events(&self) -> Vec<NativeTrayEvent> {
            self.tray
                .events()
                .filter_map(|ev| match ev {
                    CpuiTrayEvent::Clicked => Some(NativeTrayEvent::Primary(None)),
                    _ => None,
                })
                .collect()
        }
    }
}

pub(super) struct NativeTray {
    inner: platform::NativeTray,
}

impl NativeTray {
    pub(super) fn create(initial: &TrayStatusSummary, waker: Waker) -> Result<Self, String> {
        let icon = tray_icon_template().ok_or_else(|| "解码系统托盘图标失败".to_string())?;
        let tooltip = tray_tooltip(initial);
        let inner = platform::NativeTray::create(&icon, &tooltip, waker)?;
        Ok(Self { inner })
    }

    pub(super) fn sync_from_summary(&self, tip: &str) {
        self.inner.set_tooltip(tip);
    }

    pub(super) fn drain_events(&self) -> Vec<NativeTrayEvent> {
        self.inner.drain_events()
    }
}

pub(super) fn resolve_popover_anchor(
    raw_physical_rect: Option<(f64, f64, f64, f64)>,
) -> TrayAnchor {
    if let Some(anchor) = resolve_anchor(raw_physical_rect) {
        return anchor;
    }
    let work_area = RectF::new(0.0, 0.0, 1440.0, 900.0);
    let edge = if cfg!(target_os = "macos") {
        PopoverAnchorEdge::Top
    } else {
        PopoverAnchorEdge::Bottom
    };
    let anchor_rect = if edge == PopoverAnchorEdge::Top {
        RectF::new(work_area.right() - 120.0, work_area.y, 24.0, 24.0)
    } else {
        RectF::new(
            work_area.right() - 120.0,
            work_area.bottom() - 32.0,
            24.0,
            24.0,
        )
    };
    TrayAnchor {
        anchor_rect,
        work_area,
        edge,
        scale_factor: 1.0,
        display_id_raw: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_png_decodes_and_fallback_anchor_is_valid() {
        let icon = tray_icon_template().expect("embedded tray template PNG must decode");
        let (w, h) = icon.size();
        assert!(w >= 32 && h >= 32, "unexpected tray icon size {w}x{h}");
        assert_eq!(w, h, "tray template icon must be square, got {w}x{h}");

        let mut glyph_pixels = 0usize;
        let mut transparent_pixels = 0usize;
        for px in icon.rgba().as_chunks::<4>().0 {
            if px[3] == 0 {
                transparent_pixels += 1;
            } else {
                glyph_pixels += 1;
                assert_eq!(
                    &px[..3],
                    &[0, 0, 0],
                    "macOS template image requires pure-black RGB on every non-transparent pixel"
                );
            }
        }
        assert!(
            glyph_pixels > 0 && transparent_pixels > 0,
            "tray template icon must contain both glyph and transparent pixels"
        );

        let tinted_light = tint_template_rgba(icon.rgba(), WIN_TRAY_DARK_INK);
        let tinted_dark = tint_template_rgba(icon.rgba(), WIN_TRAY_LIGHT_INK);
        assert_eq!(tinted_light.len(), icon.rgba().len());
        assert_eq!(tinted_dark.len(), icon.rgba().len());
        for ((src, light), dark) in icon
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(tinted_light.as_chunks::<4>().0)
            .zip(tinted_dark.as_chunks::<4>().0)
        {
            assert_eq!(light[3], src[3]);
            assert_eq!(dark[3], src[3]);
            if src[3] > 0 {
                assert_eq!(&light[..3], &WIN_TRAY_DARK_INK);
                assert_eq!(&dark[..3], &WIN_TRAY_LIGHT_INK);
            }
        }

        let anchor = resolve_popover_anchor(None);
        assert!(anchor.work_area.is_valid());
        assert!(anchor.anchor_rect.is_valid());
        if cfg!(target_os = "macos") {
            assert_eq!(anchor.edge, PopoverAnchorEdge::Top);
        } else {
            assert_eq!(anchor.edge, PopoverAnchorEdge::Bottom);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_tray_icon_downscale_preserves_dimensions_and_alpha() {
        let icon = tray_icon_template().expect("decode icon");
        let (w, h) = icon.size();
        let scaled = platform::scale_rgba_box(icon.rgba(), w, h, 24);
        assert_eq!(scaled.len(), 24 * 24 * 4);
        assert!(
            scaled.as_chunks::<4>().0.iter().any(|px| px[3] > 200),
            "scaled tray icon must contain opaque brand pixels"
        );
    }

    #[cfg(windows)]
    #[test]
    fn double_click_purges_queued_primary_and_suppresses_trailing_nin_select() {
        use std::time::Duration;

        let t0 = Instant::now();
        let mut q = platform::EventQueue::default();

        assert!(q.push_primary(None, t0));
        q.push_double_click(t0 + Duration::from_millis(80));
        assert!(!q.push_primary(None, t0 + Duration::from_millis(120)));
        assert!(!q.push_primary(None, t0 + Duration::from_millis(479)));
        assert_eq!(q.drain(), vec![NativeTrayEvent::OpenMain]);

        assert!(q.push_primary(
            None,
            t0 + Duration::from_millis(80) + platform::DBLCLK_SUPPRESS_WINDOW
        ));
        assert_eq!(q.drain(), vec![NativeTrayEvent::Primary(None)]);
    }
}
