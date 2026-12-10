//! Native OS tray icon (`tray-icon`) creation, click signal routing, and logical anchor fallback.

use std::sync::Mutex;
use std::time::Instant;

use gpui_kit::{App, Image, ImageFormat};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use zenpie_desktop::tray::{
    RectF, TrayAnchor, TraySnapshot, infer_anchor_edge, normalize_scale_factor, resolve_anchor,
    tray_tooltip,
};

#[cfg(windows)]
use super::tray_coordinator::TrayPopupKind;

static LAST_TRAY_CLICK: Mutex<Option<Instant>> = Mutex::new(None);

fn note_tray_click() {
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
const TRAY_ICON_PNG: &[u8] =
    include_bytes!("../../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-32.png");
#[cfg(target_os = "macos")]
const TRAY_ICON_SVG: &[u8] =
    include_bytes!("../../../../assets/brand/svg/symbol/zenpie-symbol-mono-ink.svg");

#[derive(Debug, Clone)]
pub(super) enum RawTraySignal {
    LeftDown,
    RightDown,
    LeftClick(Option<(f64, f64, f64, f64)>),
    RightClick(Option<(f64, f64, f64, f64)>),
    DoubleClick,
    SnapshotUpdated,
    #[cfg(windows)]
    PopupHidden(TrayPopupKind),
}

pub(super) struct NativeTray {
    tray_icon: TrayIcon,
}

fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(bgra.len());
    let (chunks, _) = bgra.as_chunks::<4>();
    for &[b, g, r, a] in chunks {
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    rgba
}

fn decode_icon(cx: &App) -> Option<Icon> {
    #[cfg(windows)]
    {
        let img = Image::from_bytes(ImageFormat::Png, TRAY_ICON_PNG.to_vec());
        if let Ok(rendered) = img.to_image_data(cx.svg_renderer())
            && let Some(bytes) = rendered.as_bytes(0)
        {
            let sz = rendered.size(0);
            let w = u32::try_from(sz.width.0).ok()?;
            let h = u32::try_from(sz.height.0).ok()?;
            let rgba = bgra_to_rgba(bytes);
            if let Ok(icon) = Icon::from_rgba(rgba, w, h) {
                return Some(icon);
            }
        }
        Icon::from_resource(1, Some((32, 32))).ok()
    }
    #[cfg(target_os = "macos")]
    {
        let img = Image::from_bytes(ImageFormat::Svg, TRAY_ICON_SVG.to_vec());
        let rendered = img.to_image_data(cx.svg_renderer()).ok()?;
        let bytes = rendered.as_bytes(0)?;
        let sz = rendered.size(0);
        let w = u32::try_from(sz.width.0).ok()?;
        let h = u32::try_from(sz.height.0).ok()?;
        let rgba = bgra_to_rgba(bytes);
        // Target 18pt tall inside macOS's 22pt menu bar while keeping full Retina pixel density.
        let scale = (f64::from(w.max(h)) / 18.0).max(1.0);
        Icon::from_rgba_with_scale(rgba, w, h, scale).ok()
    }
}

fn extract_raw_rect(
    rect: tray_icon::Rect,
    position: tray_icon::dpi::PhysicalPosition<f64>,
) -> Option<(f64, f64, f64, f64)> {
    let icon = (rect.size.width > 0 && rect.size.height > 0).then_some((
        rect.position.x,
        rect.position.y,
        f64::from(rect.size.width),
        f64::from(rect.size.height),
    ));
    #[cfg(windows)]
    let scale = super::win_tray_anchor::scale_for_physical_point(position.x, position.y);
    #[cfg(not(windows))]
    let scale = 2.0;
    zenpie_desktop::tray::reconcile_tray_icon_rect(icon, Some((position.x, position.y)), scale)
}

impl NativeTray {
    pub(super) fn create(
        initial: &TraySnapshot,
        tx: UnboundedSender<RawTraySignal>,
        cx: &App,
    ) -> Result<Self, String> {
        // Do not attach a native OS `muda` menu: both left-click (`440px` mini popover)
        // and right-click (`248px` quick menu) render as Google Material 3 frosted GPUI popups.
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if matches!(&event, TrayIconEvent::Click { .. }) {
                note_tray_click();
                #[cfg(windows)]
                super::win_tray_anchor::allow_foreground_for_self();
            }
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Down,
                    ..
                } => {
                    let _ = tx.send(RawTraySignal::LeftDown);
                }
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Down,
                    ..
                } => {
                    let _ = tx.send(RawTraySignal::RightDown);
                }
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    rect,
                    position,
                    ..
                } => {
                    let _ = tx.send(RawTraySignal::LeftClick(extract_raw_rect(rect, position)));
                }
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Up,
                    rect,
                    position,
                    ..
                } => {
                    let _ = tx.send(RawTraySignal::RightClick(extract_raw_rect(rect, position)));
                }
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    let _ = tx.send(RawTraySignal::DoubleClick);
                }
                _ => {}
            }
        }));

        let mut builder = TrayIconBuilder::new()
            .with_id("zenpie.desktop.tray")
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(false)
            .with_tooltip(tray_tooltip(&initial.summary));

        if let Some(icon) = decode_icon(cx) {
            #[cfg(target_os = "macos")]
            {
                builder = builder
                    .with_icon_templated(icon)
                    .with_autosave_name("dev.zenpie.desktop.tray");
            }
            #[cfg(windows)]
            {
                builder = builder.with_icon(icon);
            }
        }

        let tray_icon = builder
            .build()
            .map_err(|e| format!("初始化系统托盘图标失败：{e}"))?;

        Ok(Self { tray_icon })
    }

    pub(super) fn sync_from_snapshot(&self, snap: &TraySnapshot) {
        let _ = self
            .tray_icon
            .set_tooltip(Some(tray_tooltip(&snap.summary)));
    }
}

pub(super) fn resolve_popover_anchor(
    raw_physical: Option<(f64, f64, f64, f64)>,
    scale_hint: f32,
    cx: &App,
) -> TrayAnchor {
    if let Some(anchor) = resolve_anchor(raw_physical) {
        return anchor;
    }
    let scale = normalize_scale_factor(scale_hint);
    let default_top = cfg!(target_os = "macos");
    let logical_raw = raw_physical.and_then(|(x, y, w, h)| {
        if x.is_finite() && y.is_finite() {
            Some(RectF::new(
                x as f32 / scale,
                y as f32 / scale,
                (w.max(0.0) as f32) / scale,
                (h.max(0.0) as f32) / scale,
            ))
        } else {
            None
        }
    });

    let displays = cx.displays();
    let matched = logical_raw
        .and_then(|rect| {
            let cx_pt = rect.center_x();
            let cy_pt = rect.center_y();
            displays.iter().find(|d| {
                let b = d.bounds();
                let bx = f32::from(b.origin.x);
                let by = f32::from(b.origin.y);
                let bw = f32::from(b.size.width);
                let bh = f32::from(b.size.height);
                cx_pt >= bx && cx_pt <= bx + bw && cy_pt >= by && cy_pt <= by + bh
            })
        })
        .cloned()
        .or_else(|| cx.primary_display())
        .or_else(|| displays.into_iter().next());

    let (work_area, display_id_raw) = if let Some(disp) = matched {
        let vb = disp.visible_bounds();
        (
            RectF::new(
                f32::from(vb.origin.x),
                f32::from(vb.origin.y),
                f32::from(vb.size.width),
                f32::from(vb.size.height),
            ),
            Some(u64::from(disp.id())),
        )
    } else {
        (RectF::new(0.0, 0.0, 1440.0, 900.0), None)
    };

    let anchor_rect = logical_raw.unwrap_or_else(|| {
        if default_top {
            RectF::new(work_area.right() - 48.0, work_area.y - 24.0, 28.0, 24.0)
        } else {
            RectF::new(work_area.right() - 48.0, work_area.bottom(), 28.0, 40.0)
        }
    });
    let edge = infer_anchor_edge(anchor_rect, work_area, default_top);
    TrayAnchor {
        anchor_rect,
        work_area,
        edge,
        scale_factor: scale,
        display_id_raw,
    }
}
