use cpui::{Context, Offscreen, Rect};

use crate::ui::ShellView;

pub(crate) fn collect_texts(ctx: &Context) -> Vec<String> {
    ctx.accessibility()
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
        .collect()
}

fn collect_bounds(ctx: &Context, needle: &str) -> Vec<Rect> {
    ctx.accessibility()
        .nodes
        .iter()
        .filter_map(|(_, n)| {
            let text = n.label().or_else(|| n.value())?;
            if text == needle {
                let b = n.bounds()?;
                Some(Rect::new(
                    b.x0 as f32,
                    b.y0 as f32,
                    (b.x1 - b.x0) as f32,
                    (b.y1 - b.y0) as f32,
                ))
            } else {
                None
            }
        })
        .collect()
}

pub(crate) fn find_bounds(ctx: &Context, needle: &str) -> Option<Rect> {
    collect_bounds(ctx, needle).into_iter().next()
}

pub(crate) fn find_all_bounds(ctx: &Context, needle: &str) -> Vec<Rect> {
    let mut out = collect_bounds(ctx, needle);
    out.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
    out
}

pub(crate) fn click_rect(ctx: &mut Context, off: &mut Offscreen, app: &mut ShellView, rect: Rect) {
    click_at(ctx, off, app, rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
}

pub(crate) fn click_at(
    ctx: &mut Context,
    off: &mut Offscreen,
    app: &mut ShellView,
    cx: f32,
    cy: f32,
) {
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(off, app);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.input.down = false;
    ctx.frame(off, app);
    ctx.input.released = false;
    ctx.frame(off, app);
}

pub(crate) fn write_offscreen_png(dir: &str, filename: &str, snap: &cpui::Snapshot) {
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
    }
    if let Some(bmp) = cpui::Bitmap::from_rgba(snap.width, snap.height, rgba)
        && let Some(img) = cpui::ClipboardImage::from_bitmap(&bmp)
    {
        let _ = std::fs::write(std::path::Path::new(dir).join(filename), img.into_png());
    }
}
