//! Shared types, constants, and helpers used across the page painter.
//!
//! Everything here is block/inline agnostic: layout knobs, the [`Styled`]
//! line-classification record, byte-offset helpers (`line_col`,
//! `source_lines`), the shared vertical-stride rule (`line_advance`), and the
//! per-line selection/highlight painter (`paint_line_selection`).

use wisp_render::{flux, Family, Style, TextEngine};

/// Mono family pinning for code runs. Body text inherits the engine-wide
/// default family (see `TextEngine::set_default_family`); code always
/// renders monospace regardless of the chosen body family.
pub(crate) const MONO: Family = Family::FLUX_TEXT_FAMILY_MONO;

/// Left/right text margin, logical pixels.
pub const MARGIN: f32 = 40.0;

/// Default body text size, logical pixels (see `wisp_core::settings`).
pub const BODY_PX: f32 = 17.0;
pub(crate) const LINE_GAP: f32 = 8.0;
pub(crate) const PARA_GAP: f32 = 12.0;
pub(crate) const BULLET_INDENT: f32 = 20.0;
/// Per-level indent step for nested lists, in logical pixels.
pub(crate) const NEST_INDENT: f32 = 18.0;
/// Width of the blockquote left bar, in logical pixels.
pub(crate) const QUOTE_BAR_W: f32 = 3.0;
/// Inset of the blockquote body from its left bar.
pub(crate) const QUOTE_INSET: f32 = 12.0;
/// Padding inside each rendered table cell, logical pixels.
pub(crate) const TABLE_CELL_PAD: f32 = 8.0;
/// Spacing between a heading/separator and the table body.
pub(crate) const TABLE_GAP: f32 = 4.0;
/// Horizontal padding inside a rendered code block.
pub(crate) const CODE_PAD_X: f32 = 12.0;
/// Gap between a code-block line-number gutter and the source text.
pub(crate) const CODE_GUTTER_GAP: f32 = 12.0;

/// An IME pre-edit string and the byte range of the caret within it
/// (`None` = hidden caret). Rendered at the caret position with an underline.
#[derive(Debug, Clone, Copy)]
pub struct Preedit<'a> {
    pub text: &'a str,
    pub caret: Option<(usize, usize)>,
}

/// The per-frame layout knobs derived from [`Settings`](wisp_core::Settings).
/// Threading this one struct through the painter keeps the paint / hit-test
/// entry points stable as more layout-affecting preferences are added.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    /// Body text size, logical pixels (headings/code scale from this).
    pub body_px: f32,
    /// Multiplier applied to every text line's advance.
    pub line_mult: f32,
    /// Show line numbers beside fenced code blocks.
    pub code_line_numbers: bool,
    /// Render markers for trailing whitespace.
    pub show_invisibles: bool,
    /// Render the whole document as Markdown source instead of the
    /// WYSIWYG "preview" view. Markers (`#`, `-`, `>`, `**`), fence
    /// lines, and image syntax all show verbatim, mirroring the per-line
    /// "caret reveals source" behaviour for every line.
    pub source_mode: bool,
}

impl Layout {
    /// A neutral default matching the historic hard-coded metrics; used by the
    /// headless / diagnostic render paths that do not load user settings.
    pub const DEFAULT: Layout = Layout {
        body_px: BODY_PX,
        line_mult: 1.5,
        code_line_numbers: true,
        show_invisibles: false,
        source_mode: false,
    };

    /// The height of one text line in `style`, scaled by [`line_mult`].
    pub fn lh(self, engine: &TextEngine, st: &Style) -> f32 {
        self.text_h(engine, st) * self.line_mult
    }

    /// The font's natural line-box height for `style`, without extra
    /// user-controlled line-height spacing.
    pub fn text_h(self, engine: &TextEngine, st: &Style) -> f32 {
        engine.measure("Ag", st).height
    }
}

impl Default for Layout {
    fn default() -> Self {
        Layout::DEFAULT
    }
}

/// One source line styled for display.
pub(crate) struct Styled<'a> {
    /// Text actually drawn (markers may be stripped).
    pub(crate) display: &'a str,
    /// Byte length of any stripped prefix (`"## "`, `"- "`) in the source.
    pub(crate) marker_len: usize,
    /// Extra left indent beyond the margin.
    pub(crate) indent: f32,
    pub(crate) style: Style,
    /// Background bar (code blocks).
    pub(crate) code_bg: bool,
    /// Plain body text — eligible for inline `**bold**` / `` `code` ``
    /// styling when it is not the caret's line.
    pub(crate) inline: bool,
    /// Draw a tinted vertical bar at the left edge (blockquote).
    pub(crate) quote: bool,
    /// Render a checkbox glyph before the text (task list item). `true` =
    /// checked, `false` = unchecked.
    pub(crate) checkbox: Option<bool>,
    /// Render a list bullet before the text. Kept separate from `indent`
    /// because blockquotes also indent their text.
    pub(crate) bullet: bool,
}

/// Geometry reported back from a paint, in absolute (unscrolled) coordinates.
pub struct PageMetrics {
    /// Total content height — the y just past the last line.
    pub content_height: f32,
    /// Absolute y of the caret's line top, if a caret was drawn. Used by
    /// the deferred caret-auto-scroll-into-view logic and by the app's
    /// visual-line Up/Down arrow navigation.
    #[allow(dead_code)]
    pub caret_y: Option<f32>,
    /// Absolute x of the caret's insertion bar, if a caret was drawn.
    /// Together with `caret_y` and `caret_h` this gives the app enough
    /// information to map arrow-key presses to visual lines without
    /// repainting.
    #[allow(dead_code)]
    pub caret_x: Option<f32>,
    /// Height of the caret's line (the glyph box).
    #[allow(dead_code)]
    pub caret_h: f32,
    /// Vertical advance (row stride) of the caret's line — the distance to the
    /// top of the next row. Visual-line Up/Down navigation steps by this, not
    /// by `caret_h`: the glyph box is shorter than the row, so stepping by
    /// `caret_h` would land back inside the same row and stall (notably on the
    /// way down, where the caret sits at the row's top).
    #[allow(dead_code)]
    pub caret_advance: f32,
}

/// A coloured byte-range to paint behind the text on a line — used for find
/// matches (current vs. others). The page painter treats these as decoration
/// layered *under* the selection: a highlight at the same range as the
/// selection still shows the selection on top.
#[derive(Debug, Clone, Copy)]
pub struct Highlight {
    pub lo: usize,
    pub hi: usize,
    pub color: u32,
}

/// `(line_index, byte_column)` of byte offset `caret`.
pub(crate) fn line_col(body: &str, caret: usize) -> (usize, usize) {
    let c = caret.min(body.len());
    let before = &body[..c];
    let line = before.bytes().filter(|&b| b == b'\n').count();
    let start = before.rfind('\n').map(|n| n + 1).unwrap_or(0);
    (line, c - start)
}

/// Source lines as `(start_byte, text_without_newline)`, including a trailing
/// empty line when the body ends with a newline (or is empty) so the caret can
/// rest there.
pub(crate) fn source_lines(body: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0usize;
    body.split('\n').map(move |line| {
        let start = offset;
        offset += line.len() + 1; // + the '\n' that split removed
        (start, line)
    })
}

/// Vertical advance for one source line, given its styled line-height `lh`.
///
/// Shared by `paint_note` and `hit_test_note` so the painted layout and
/// click hit-testing can never drift apart. The rules encode wisp's newline
/// model:
///
/// - **Blank line** → `lh`: one empty row. This is what makes a double newline
///   (`\n\n`) read as a paragraph break with a clear gap, as opposed to a
///   single `\n` soft-break, which the paragraph painter flows into the same
///   wrapped line (no row of its own).
/// - **Code line** → `lh + LINE_GAP`: tight uniform spacing so the background
///   bars tile seamlessly.
/// - **Heading** → `lh + PARA_GAP`: a block-level break gets breathing room
///   even without a surrounding blank line.
/// - **Anything else** (bullet, quote, table, plain line) → `lh + LINE_GAP`.
pub(crate) fn line_advance(lh: f32, in_code_block: bool, is_blank: bool, is_heading: bool) -> f32 {
    if in_code_block {
        lh + LINE_GAP
    } else if is_blank {
        lh
    } else if is_heading {
        lh + PARA_GAP
    } else {
        lh + LINE_GAP
    }
}

/// Paint the selection highlight for the source range `[lo, hi)` on a single
/// line. `raw`/`start`/`marker_len`/`display` come from the line's
/// classification; `x`/`y`/`h` are its pixel position and highlight height.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_line_selection(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    raw: &str,
    start: usize,
    x: f32,
    y: f32,
    h: f32,
    marker_len: usize,
    display: &str,
    st: &Style,
    color: u32,
    lo: usize,
    hi: usize,
) {
    // Map source bytes to display bytes: drop the `start` offset and any
    // stripped marker prefix, then clamp to the displayed run.
    let to_disp = |b: usize| -> usize {
        b.saturating_sub(start)
            .saturating_sub(marker_len)
            .min(display.len())
    };
    let disp_lo = to_disp(lo);
    let disp_hi = to_disp(hi).max(disp_lo);
    if disp_lo == disp_hi {
        // Empty intersection on the displayed run (e.g. the selection sits in
        // a stripped marker prefix, or covers an empty line). Draw a thin bar
        // at the line's left edge so multi-line selections stay continuous.
        let pen_x = engine.shaper().x_for_byte(display, disp_lo, st);
        canvas.fill_rect(x + pen_x, y, 2.0, h, color);
        return;
    }
    for r in engine
        .shaper()
        .selection_rects(display, disp_lo, disp_hi, st)
    {
        if r.x1 > r.x0 {
            canvas.fill_rect(x + r.x0, y, r.x1 - r.x0, h, color);
        }
    }
    // Suppress unused-warning when there's nothing else to do with `raw`.
    let _ = raw;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_advance_blank_line_is_a_full_paragraph_gap() {
        // The newline-rendering regression: a blank line (a `\n\n` paragraph
        // separator) must occupy one full empty row, not collapse to zero.
        // Otherwise a double newline renders identically to a single `\n`
        // soft-break and paragraphs jam together with no visible gap.
        let lh = 30.0;
        let blank = line_advance(lh, false, true, false);
        assert_eq!(blank, lh, "blank line must advance one empty row");
        assert!(blank > 0.0, "blank line must create visible separation");
    }

    #[test]
    fn line_advance_distinguishes_line_roles() {
        let lh = 30.0;
        // Code tiles tight for seamless background bars.
        assert_eq!(line_advance(lh, true, false, false), lh + LINE_GAP);
        // Headings get extra breathing room.
        assert_eq!(line_advance(lh, false, false, true), lh + PARA_GAP);
        // Plain / bullet / quote lines use tight list spacing.
        assert_eq!(line_advance(lh, false, false, false), lh + LINE_GAP);
        // A code-block blank line stays on the tight code stride, not the
        // paragraph row (code takes precedence over the blank rule).
        assert_eq!(line_advance(lh, true, true, false), lh + LINE_GAP);
    }
}
