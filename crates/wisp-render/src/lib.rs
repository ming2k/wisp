//! wisp-render — the rendering layer over the [`flux`] graphics stack.
//!
//! This crate re-exports flux's RAII handles (device, surface, canvas, …) and
//! adds wisp-specific drawing on top: a colour palette, a theme, and block
//! painters. As wisp grows it gains a glyph-run cache backed by `flux::text`.
//!
//! It deliberately knows nothing about the document *model* (that is
//! `wisp-core`); it only knows how to turn geometry + text into pixels.

pub use flux;
pub use flux_text;

mod color;
mod image;
mod text;
mod theme;

pub use color::Rgba;
pub use image::{CachedImage, ImageCache};
pub use text::{style, Family, Metrics, Style, TextEngine, WrappedLine, XRange};
pub use theme::Theme;

/// Fill a rounded rectangle with a packed solid color.
pub fn fill_round_rect(
    canvas: &flux::Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: u32,
) {
    let r = flux::sys::flux_rect { x, y, w, h };
    unsafe { flux::sys::flux_canvas_fill_rrect(canvas.as_raw(), r, radius, color) };
}

/// Stroke a rounded rectangle with a packed solid color.
pub fn stroke_round_rect(
    canvas: &flux::Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: u32,
    width: f32,
) {
    let r = flux::sys::flux_rect { x, y, w, h };
    unsafe { flux::sys::flux_canvas_stroke_rrect(canvas.as_raw(), r, radius, color, width) };
}

/// Convenience: a [`flux::Device`] suitable for offscreen rendering (no
/// window, no swapchain). Used by headless tests and the M1 render-to-PNG
/// path.
pub fn headless_device() -> Result<flux::Device, flux::Error> {
    flux::Device::new(/* headless = */ true, &[], &[])
}
