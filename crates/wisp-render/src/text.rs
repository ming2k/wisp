//! Text rendering for wisp, over `flux::text` (formerly libflux-text, merged
//! into libflux as the `text` module in flux v0.1).
//!
//! [`TextEngine`] bundles a flux text shaping context with the per-frame arena
//! its glyph quads are allocated from. The render loop calls
//! [`TextEngine::frame_reset`] once per frame, then [`TextEngine::draw`] for
//! each run; [`TextEngine::measure`] is available for layout without painting.

pub use flux_text::{Family, Metrics, Style, XRange};
pub use flux_text_layout::WrappedLine;

use crate::color::Rgba;

/// Scratch capacity for one frame's worth of glyph quads. Generous for a
/// screenful of note text; grows are a future concern, not a correctness one.
const ARENA_BYTES: usize = 1 << 20; // 1 MiB

/// A shaping + drawing context paired with its per-frame scratch arena.
pub struct TextEngine {
    text: flux_text::Text,
    arena: flux::Arena,
}

impl TextEngine {
    /// Create an engine that uploads its glyph atlas through `device`.
    pub fn new(device: &flux::Device) -> Result<TextEngine, Box<dyn std::error::Error>> {
        let text = flux_text::Text::new(device)?;
        let arena = flux::Arena::with_capacity(ARENA_BYTES)?;
        Ok(TextEngine { text, arena })
    }

    /// Set the device-pixel scale (HiDPI). Call when the surface scale changes.
    pub fn set_scale(&self, scale: f32) {
        self.text.set_scale(scale);
    }

    /// Set the family that `Family::FLUX_TEXT_FAMILY_DEFAULT` resolves to.
    /// Applied engine-wide; every style that does not pin a family itself
    /// (i.e. all body text) picks this up.
    pub fn set_default_family(&self, family: Family) {
        self.text.set_default_family(family);
    }

    /// Reclaim the glyph-quad scratch. Call once at the top of each frame,
    /// before any [`draw`](Self::draw) calls for that frame.
    pub fn frame_reset(&self) {
        self.arena.reset();
    }

    /// Shaped extent of `s` in `style`, logical pixels.
    pub fn measure(&self, s: &str, style: &Style) -> Metrics {
        self.text.measure(s, style)
    }

    /// Greedy word-wrap `s` to fit `max_width`. Forwards to the Layer-1
    /// `flux_text_layout::wrap` helper so callers don't need to thread the
    /// inner shaper separately. Each atom is measured as raw source at
    /// `style`; use [`wrap_with`](Self::wrap_with) when the drawn
    /// representation differs from the raw bytes.
    pub fn wrap(&self, s: &str, style: &Style, max_width: f32) -> Vec<WrappedLine> {
        flux_text_layout::wrap(&self.text, s, style, max_width)
    }

    /// Like [`wrap`](Self::wrap), but each atom's width comes from `measure`
    /// rather than the raw-source shape. Forwards to
    /// `flux_text_layout::wrap_with` so callers can account for a drawn
    /// representation that differs from the raw bytes (hidden inline markup,
    /// per-run marks).
    pub fn wrap_with(
        &self,
        s: &str,
        style: &Style,
        max_width: f32,
        measure: impl Fn(std::ops::Range<usize>) -> f32,
    ) -> Vec<WrappedLine> {
        flux_text_layout::wrap_with(&self.text, s, style, max_width, measure)
    }

    /// Knuth-Plass optimal wrap with a caller-supplied measure — same
    /// contract as [`wrap_with`](Self::wrap_with) but minimising
    /// whole-paragraph demerit (badness + fitness-class evenness) instead of
    /// filling each line greedily. Forwards to
    /// `flux_text_layout::wrap_optimal_with`; falls back to greedy for very
    /// long inputs. Used for paragraph body, where global optimisation
    /// avoids stranding short lines.
    pub fn wrap_optimal_with(
        &self,
        s: &str,
        style: &Style,
        max_width: f32,
        measure: impl Fn(std::ops::Range<usize>) -> f32,
    ) -> Vec<WrappedLine> {
        flux_text_layout::wrap_optimal_with(&self.text, s, style, max_width, measure)
    }

    /// Paint `s` with its top-left at `(x, y)` (logical pixels).
    pub fn draw(&self, canvas: &flux::Canvas, x: f32, y: f32, s: &str, style: &Style) {
        self.text.draw(canvas, &self.arena, x, y, s, style);
    }

    /// Access the underlying flux text context for caret/selection mapping.
    pub fn shaper(&self) -> &flux_text::Text {
        &self.text
    }
}

/// Build a flux text [`Style`] from a size and a wisp [`Rgba`] colour.
pub fn style(size_px: f32, color: Rgba) -> Style {
    Style::new(size_px, color.to_flux())
}
