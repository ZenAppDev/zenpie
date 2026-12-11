//! Native OS tray icon powered by pure-Rust `cpui-desktop::Tray` (zero C dependencies).

use std::sync::Mutex;
use std::time::Instant;

use cpui::{Bitmap, Waker};
use cpui_desktop::{Tray, TrayEvent as CpuiTrayEvent, TrayItem, TrayMenu};
use zenpie_desktop::tray::{
    PopoverAnchorEdge, RectF, TrayAnchor, TraySnapshot, resolve_anchor, tray_gateway_menu_label,
    tray_tooltip, tray_update_phase_label,
};

static LAST_TRAY_CLICK: Mutex<Option<Instant>> = Mutex::new(None);

const TRAY_ICON_PNG: &[u8] =
    include_bytes!("../../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");

pub(super) const MENU_OPEN: &str = "open";
pub(super) const MENU_POPOVER: &str = "popover";
pub(super) const MENU_QUICK_MENU: &str = "quick_menu";
pub(super) const MENU_TOGGLE_GW: &str = "toggle_gateway";
pub(super) const MENU_UPDATE_NOW: &str = "update_now";
pub(super) const MENU_QUIT_UI: &str = "quit_ui";
pub(super) const MENU_QUIT_ALL: &str = "quit_all";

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

fn build_tray_menu(snap: &TraySnapshot) -> TrayMenu {
    let gw_label = tray_gateway_menu_label(&snap.summary, snap.gateway_busy);
    let update_label = tray_update_phase_label(&snap.summary, &snap.update_phase);
    TrayMenu::new()
        .item(TrayItem::new(MENU_OPEN, "打开 ZenPie 主窗口"))
        .item(TrayItem::new(MENU_POPOVER, "状态浮窗"))
        .item(TrayItem::new(MENU_QUICK_MENU, "快捷操作浮层"))
        .separator()
        .item(TrayItem::new(MENU_TOGGLE_GW, gw_label).disabled(snap.gateway_busy))
        .item(TrayItem::new(MENU_UPDATE_NOW, update_label).disabled(snap.update_phase.is_busy()))
        .separator()
        .item(TrayItem::new(
            MENU_QUIT_UI,
            "仅退出界面（保持本地服务运行）",
        ))
        .item(TrayItem::new(MENU_QUIT_ALL, "全部退出（含本地服务）"))
}

pub(super) struct NativeTray {
    tray: Tray,
}

impl NativeTray {
    pub(super) fn create(initial: &TraySnapshot, waker: Waker) -> Result<Self, String> {
        let icon =
            Bitmap::from_png(TRAY_ICON_PNG).map_err(|e| format!("解码系统托盘图标失败：{e}"))?;
        let tray = Tray::new("dev.zenpie.desktop", &icon)
            .map_err(|e| format!("初始化系统托盘图标失败：{e}"))?;
        tray.wake_with(waker);
        tray.set_tooltip(&tray_tooltip(&initial.summary));
        tray.set_menu(&build_tray_menu(initial));
        Ok(Self { tray })
    }

    pub(super) fn sync_from_snapshot(&self, snap: &TraySnapshot) {
        self.tray.set_tooltip(&tray_tooltip(&snap.summary));
        self.tray.set_menu(&build_tray_menu(snap));
    }

    pub(super) fn drain_events(&self) -> Vec<CpuiTrayEvent> {
        self.tray.events().collect()
    }
}

pub(super) fn resolve_popover_anchor() -> TrayAnchor {
    if let Some(anchor) = resolve_anchor(None) {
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
