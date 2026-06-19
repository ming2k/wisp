//! Painting a note page onto a flux canvas — shared by the headless
//! (render-to-PNG) and windowed paths.
//!
//! The painter is line-based so it can place the caret exactly: it tracks each
//! source line's byte offset, styles it by its Markdown role, and — when a
//! line holds the caret — measures the prefix to position the insertion bar.
//! (The structured block model in `wisp_core::doc` is used for export/search;
//! this is the editing layout.)

use std::collections::HashMap;

use wisp_render::{flux, style, ImageCache, Rgba, Style, TextEngine, Theme};

/// An IME pre-edit string and the byte range of the caret within it
/// (`None` = hidden caret). Rendered at the caret position with an underline.
#[derive(Debug, Clone, Copy)]
pub struct Preedit<'a> {
    pub text: &'a str,
    pub caret: Option<(usize, usize)>,
}

/// Left/right text margin, logical pixels.
pub const MARGIN: f32 = 56.0;

/// Default body text size, logical pixels (see `wisp_core::settings`).
pub const BODY_PX: f32 = 17.0;
const LINE_GAP: f32 = 8.0;
const PARA_GAP: f32 = 12.0;
const BULLET_INDENT: f32 = 20.0;
/// Per-level indent step for nested lists, in logical pixels.
const NEST_INDENT: f32 = 18.0;
/// Width of the blockquote left bar, in logical pixels.
const QUOTE_BAR_W: f32 = 3.0;
/// Inset of the blockquote body from its left bar.
const QUOTE_INSET: f32 = 12.0;
/// Padding inside each rendered table cell, logical pixels.
const TABLE_CELL_PAD: f32 = 8.0;
/// Spacing between a heading/separator and the table body.
const TABLE_GAP: f32 = 4.0;

/// One source line styled for display.
struct Styled<'a> {
    /// Text actually drawn (markers may be stripped).
    display: &'a str,
    /// Byte length of any stripped prefix (`"## "`, `"- "`) in the source.
    marker_len: usize,
    /// Extra left indent beyond the margin.
    indent: f32,
    style: Style,
    /// Background bar (code blocks).
    code_bg: bool,
    /// Plain body text — eligible for inline `**bold**` / `` `code` ``
    /// styling when it is not the caret's line.
    inline: bool,
    /// Draw a tinted vertical bar at the left edge (blockquote).
    quote: bool,
    /// Render a checkbox glyph before the text (task list item). `true` =
    /// checked, `false` = unchecked.
    checkbox: Option<bool>,
}

/// Geometry reported back from a paint, in absolute (unscrolled) coordinates.
pub struct PageMetrics {
    /// Total content height — the y just past the last line.
    pub content_height: f32,
    /// Absolute y of the caret's line top, if a caret was drawn.
    pub caret_y: Option<f32>,
    /// Height of the caret's line.
    pub caret_h: f32,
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

/// Paint a note body, scrolled up by `scroll_y` pixels. If `caret` is
/// `Some(byte_offset)`, an insertion bar is drawn there. If `selection` is
/// `Some((lo, hi))`, the byte range `[lo, hi)` is highlighted. If `preedit`
/// is `Some`, its text is drawn at the caret with an underline. `highlights`
/// are additional byte ranges drawn behind the text in their own colour —
/// find matches, currently. Returns page geometry (in absolute coordinates)
/// for scroll clamping and caret-tracking.
#[allow(clippy::too_many_arguments)]
pub fn paint_note(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    body: &str,
    caret: Option<usize>,
    selection: Option<(usize, usize)>,
    preedit: Option<Preedit<'_>>,
    highlights: &[Highlight],
    images: &ImageCache,
    page_w: f32,
    scroll_y: f32,
    body_px: f32,
) -> PageMetrics {
    let content_w = (page_w - MARGIN * 2.0).max(0.0);
    let code_px = (body_px - 2.0).max(8.0);
    let caret_lc = caret.map(|c| line_col(body, c));

    // Pre-scan for GFM pipe-tables. The main loop is single-pass; a table
    // needs all its rows measured before any cell can be drawn, so we collect
    // them up front and skip their source lines during the regular pass.
    let tables = scan_tables(body, engine, body_px, theme);
    let mut tables_by_line: HashMap<usize, usize> = HashMap::new();
    for (idx, t) in tables.iter().enumerate() {
        for l in t.first_line..t.last_line_exclusive {
            tables_by_line.insert(l, idx);
        }
    }

    let mut y = MARGIN - scroll_y;
    let mut in_code = false;
    // Per-block syntect state. Held outside the loop so consecutive code
    // lines share parse state (multi-line comments, etc.).
    let mut highlighter: Option<crate::syntax::HighlightLines<'static>> = None;
    let mut caret_box: Option<(f32, f32, f32)> = None; // x, y, height

    for (line_idx, (start, raw)) in source_lines(body).enumerate() {
        // Table rows are rendered as a block when the loop reaches the
        // block's first line; subsequent rows are skipped here.
        if let Some(&table_idx) = tables_by_line.get(&line_idx) {
            let first_line = tables[table_idx].first_line;
            if line_idx == first_line {
                let block = &tables[table_idx];
                let on_caret_table = caret_lc
                    .map(|(l, _)| l >= block.first_line && l < block.last_line_exclusive)
                    .unwrap_or(false);
                y = paint_table(
                    canvas,
                    engine,
                    theme,
                    block,
                    y,
                    body_px,
                    on_caret_table,
                    caret_lc,
                    selection,
                    start,
                );
            }
            continue;
        }

        // Fence lines toggle code mode and are drawn as faint markers.
        if raw.trim_start().starts_with("```") {
            if !in_code {
                // Opening fence: capture the language hint (the text after
                // the three backticks, trimmed) and start a fresh
                // highlighter for the block.
                let lang = raw
                    .trim_start()
                    .strip_prefix("```")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                highlighter = Some(match lang.as_deref() {
                    Some(l) => crate::syntax::begin(l, theme.is_dark()),
                    None => crate::syntax::begin("", theme.is_dark()),
                });
            } else {
                highlighter = None;
            }
            in_code = !in_code;
            let st = style(code_px, theme.muted);
            let lh = line_height(engine, &st);
            if Some(line_idx) == caret_lc.map(|(l, _)| l) {
                caret_box = Some((MARGIN, y, lh));
            }
            y += lh + LINE_GAP * 0.5;
            continue;
        }

        let on_caret_line = caret_lc.map(|(l, _)| l) == Some(line_idx);

        // A standalone image renders as the picture itself — unless the caret
        // is on its line, where the raw `![alt](src)` shows for editing.
        if !in_code && !on_caret_line {
            if let Some((_alt, src)) = parse_image_line(raw) {
                if let Some(cimg) = images.get(src) {
                    let scale = (content_w / cimg.width as f32).min(1.0);
                    let dw = cimg.width as f32 * scale;
                    let dh = cimg.height as f32 * scale;
                    canvas.draw_image(&cimg.image, MARGIN, y, dw, dh);
                    y += dh + PARA_GAP;
                    continue;
                }
            }
        }

        let sl = classify(raw, in_code, theme, body_px);
        let lh = line_height(engine, &sl.style);
        let x = MARGIN + sl.indent;

        // When the caret is on a marker-bearing line (heading, bullet, task
        // item, quote), show the *raw* source so the user can edit the
        // markup. Otherwise paint the marker glyph / bar and the stripped
        // display text.
        let reveal_markers = on_caret_line && sl.marker_len > 0;

        if sl.code_bg {
            canvas.fill_rect(
                MARGIN - 12.0,
                y - 3.0,
                content_w + 24.0,
                lh + 6.0,
                theme.code_bg.to_flux(),
            );
        }
        if sl.quote && !reveal_markers {
            // Blockquote: a tinted vertical bar at the page margin.
            canvas.fill_rect(
                MARGIN,
                y - 1.0,
                QUOTE_BAR_W,
                lh + 2.0,
                theme.muted.with_alpha(80).to_flux(),
            );
        }
        if sl.indent > 0.0 && sl.checkbox.is_none() && !reveal_markers {
            // Bullet marker.
            let dot = style(body_px, theme.muted);
            engine.draw(canvas, MARGIN, y, "\u{2022}", &dot);
        }
        if let Some(checked) = sl.checkbox {
            if !reveal_markers {
                // Task-list checkbox: an empty/filled square glyph.
                let glyph = if checked { "\u{2612}" } else { "\u{2610}" };
                let cb_style = style(body_px, theme.accent);
                engine.draw(canvas, MARGIN, y, glyph, &cb_style);
            }
        }

        // Find highlights: painted *before* the selection so the selection
        // (and current-match emphasis) sits on top. Same per-line mapping
        // as the selection.
        if !highlights.is_empty() {
            let line_end = start + raw.len();
            let (hl_draw, hl_x, hl_marker_len) = if reveal_markers {
                (raw, MARGIN, 0)
            } else {
                (sl.display, x, sl.marker_len)
            };
            for hl in highlights
                .iter()
                .filter(|h| h.lo < line_end && h.hi > start)
            {
                paint_line_selection(
                    canvas,
                    engine,
                    raw,
                    start,
                    hl_x,
                    y,
                    lh,
                    hl_marker_len,
                    hl_draw,
                    &sl.style,
                    hl.color,
                    hl.lo.max(start),
                    hl.hi.min(line_end),
                );
            }
        }

        // Selection highlight for the part of [sel_lo, sel_hi) on this line.
        // Drawn before the text so glyphs sit on top of the fill.
        if let Some((sel_lo, sel_hi)) = selection {
            let line_end = start + raw.len();
            if sel_lo < line_end && sel_hi > start {
                let lo = sel_lo.max(start);
                let hi = sel_hi.min(line_end);
                // When markers are revealed (caret line) we draw the raw
                // text, so the selection must map to raw bytes — no marker
                // stripping. Otherwise map to the stripped display.
                let (sel_draw, sel_x, sel_marker_len) = if reveal_markers {
                    (raw, MARGIN, 0)
                } else {
                    (sl.display, x, sl.marker_len)
                };
                paint_line_selection(
                    canvas,
                    engine,
                    raw,
                    start,
                    sel_x,
                    y,
                    lh,
                    sel_marker_len,
                    sel_draw,
                    &sl.style,
                    theme.selection.to_flux(),
                    lo,
                    hi,
                );
            }
        }

        if !sl.display.is_empty() || reveal_markers {
            if reveal_markers {
                // Caret line on a marker-bearing block: paint the raw source
                // verbatim so `#`, `-`, `[ ]`, `>` etc. are editable.
                engine.draw(canvas, MARGIN, y, raw, &sl.style);
            } else if sl.inline && !on_caret_line {
                // Inactive line: hide markers, apply bold / code styling.
                draw_inline(canvas, engine, x, y, sl.display, &sl.style, theme);
            } else if in_code && !on_caret_line && highlighter.is_some() {
                // Highlighted code line: tint each syntect run, falling back
                // to the line style when the run has no colour of its own.
                let h = highlighter.as_mut().unwrap();
                let runs = h.highlight(sl.display);
                let mut pen_x = x;
                for run in runs {
                    let mut run_style = sl.style;
                    if let Some(rgb) = run.color {
                        run_style.color = Rgba::rgb(
                            ((rgb >> 16) & 0xFF) as u8,
                            ((rgb >> 8) & 0xFF) as u8,
                            (rgb & 0xFF) as u8,
                        )
                        .to_flux();
                    }
                    if run.bold {
                        run_style.weight = 700.0;
                    }
                    engine.draw(canvas, pen_x, y, &run.text, &run_style);
                    pen_x += engine.measure(&run.text, &run_style).width;
                }
            } else {
                // Caret line on a marker-less block, or non-inline inactive
                // line: stripped display text.
                engine.draw(canvas, x, y, sl.display, &sl.style);
            }
        }

        if let Some((cl, cc)) = caret_lc {
            if cl == line_idx {
                // When markers are revealed, map the caret directly against
                // the raw line at MARGIN; otherwise against the stripped
                // display at the indented x.
                let (caret_text, caret_x_base, caret_col) = if reveal_markers {
                    (raw, MARGIN, cc)
                } else {
                    let disp_col = cc.saturating_sub(sl.marker_len);
                    (sl.display, x, disp_col)
                };
                let offset = engine.shaper().x_for_byte(caret_text, caret_col, &sl.style);
                caret_box = Some((caret_x_base + offset, y, lh));
            }
        }

        // Vertical advance: blank lines and headings get extra breathing room.
        y += lh;
        if raw.trim().is_empty() {
            y += body_px * 0.4;
        } else if sl.marker_len > 0 && sl.indent == 0.0 && is_heading(raw) {
            y += PARA_GAP;
        } else {
            y += LINE_GAP;
        }
    }

    // Regular caret bar — suppressed while the IME is composing so the
    // IME's own caret indicator inside the preedit (drawn below) is the
    // only caret visible. Without this, a static blue bar sits at the
    // preedit start and looks "stuck" when the IME caret moves within
    // the composition.
    if let Some((cx, cy, ch)) = caret_box {
        let preedit_active = preedit.map_or(false, |p| !p.text.is_empty());
        if !preedit_active {
            let caret = Rgba::hex(0x3B82F6);
            canvas.fill_rect(cx, cy - 1.0, 2.0, ch + 2.0, caret.to_flux());
        }
    }

    // IME pre-edit text drawn at the caret with an underline and the IME's
    // own caret indicator at the composition cursor position.
    if let (Some(preedit), Some((cx, cy, ch))) = (preedit, caret_box) {
        if !preedit.text.is_empty() {
            let st = style(body_px.max(8.0), theme.text);
            let m = engine.measure(preedit.text, &st);
            // Underline one pixel thick, just under the baseline.
            let underline_y = cy + ch - 2.0;
            canvas.fill_rect(cx, underline_y, m.width, 1.0, theme.text.to_flux());
            // A short bar at the IME caret position within the preedit, if
            // the IME reported one. This is what moves when the user presses
            // arrow keys inside the composition (the IME updates the caret
            // range and sends a new Preedit event).
            if let Some((lo, hi)) = preedit.caret {
                let x_lo = engine.shaper().x_for_byte(preedit.text, lo, &st);
                let x_hi = engine.shaper().x_for_byte(preedit.text, hi, &st);
                let w = (x_hi - x_lo).max(2.0);
                canvas.fill_rect(
                    cx + x_lo,
                    cy - 1.0,
                    w,
                    ch + 2.0,
                    Rgba::hex(0x3B82F6).to_flux(),
                );
            }
            engine.draw(canvas, cx, cy, preedit.text, &st);
        }
    }

    PageMetrics {
        content_height: y + scroll_y,
        caret_y: caret_box.map(|(_, cy, _)| cy + scroll_y),
        caret_h: caret_box.map(|(_, _, ch)| ch).unwrap_or(0.0),
    }
}

/// Paint the selection highlight for the source range `[lo, hi)` on a single
/// line. `raw`/`start`/`marker_len`/`display` come from the line's
/// classification; `x`/`y`/`lh` are its pixel position and line height.
#[allow(clippy::too_many_arguments)]
fn paint_line_selection(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    raw: &str,
    start: usize,
    x: f32,
    y: f32,
    lh: f32,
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
        canvas.fill_rect(x + pen_x, y, 2.0, lh, color);
        return;
    }
    for r in engine
        .shaper()
        .selection_rects(display, disp_lo, disp_hi, st)
    {
        if r.x1 > r.x0 {
            canvas.fill_rect(x + r.x0, y, r.x1 - r.x0, lh, color);
        }
    }
    // Suppress unused-warning when there's nothing else to do with `raw`.
    let _ = raw;
}

/// Map an editor-local click to a source byte offset using the same line
/// layout as [`paint_note`].
pub fn hit_test_note(
    engine: &TextEngine,
    theme: Theme,
    body: &str,
    caret: Option<usize>,
    images: &ImageCache,
    x: f32,
    y: f32,
    page_w: f32,
    scroll_y: f32,
    body_px: f32,
) -> usize {
    let content_w = (page_w - MARGIN * 2.0).max(0.0);
    let code_px = (body_px - 2.0).max(8.0);
    let target_y = y + scroll_y;
    let caret_lc = caret.map(|c| line_col(body, c));

    let mut line_y = MARGIN;
    let mut in_code = false;
    let mut last_line_end = body.len();

    for (line_idx, (start, raw)) in source_lines(body).enumerate() {
        let line_end = start + raw.len();
        last_line_end = line_end.min(body.len());

        if raw.trim_start().starts_with("```") {
            in_code = !in_code;
            let st = style(code_px, theme.muted);
            let lh = line_height(engine, &st);
            let next_y = line_y + lh + LINE_GAP * 0.5;
            if target_y < next_y {
                return line_hit_plain(engine, raw, start, x, MARGIN, 0, raw, &st);
            }
            line_y = next_y;
            continue;
        }

        let on_caret_line = caret_lc.map(|(l, _)| l) == Some(line_idx);

        if !in_code && !on_caret_line {
            if let Some((_alt, src)) = parse_image_line(raw) {
                if let Some(cimg) = images.get(src) {
                    let scale = (content_w / cimg.width as f32).min(1.0);
                    let dh = cimg.height as f32 * scale;
                    let next_y = line_y + dh + PARA_GAP;
                    if target_y < next_y {
                        return if x <= MARGIN { start } else { line_end };
                    }
                    line_y = next_y;
                    continue;
                }
            }
        }

        let sl = classify(raw, in_code, theme, body_px);
        let lh = line_height(engine, &sl.style);
        let line_x = MARGIN + sl.indent;
        let reveal_markers = on_caret_line && sl.marker_len > 0;
        let mut next_y = line_y + lh;
        if raw.trim().is_empty() {
            next_y += body_px * 0.4;
        } else if sl.marker_len > 0 && sl.indent == 0.0 && is_heading(raw) {
            next_y += PARA_GAP;
        } else {
            next_y += LINE_GAP;
        }

        if target_y < next_y {
            return if on_caret_line {
                let (draw, draw_x) = if reveal_markers {
                    (raw, MARGIN)
                } else {
                    (sl.display, line_x)
                };
                line_hit_plain(engine, raw, start, x, draw_x, 0, draw, &sl.style)
            } else if sl.inline {
                line_hit_inline(
                    engine,
                    theme,
                    raw,
                    start,
                    x,
                    line_x,
                    sl.marker_len,
                    sl.display,
                    &sl.style,
                )
            } else {
                line_hit_plain(
                    engine,
                    raw,
                    start,
                    x,
                    line_x,
                    sl.marker_len,
                    sl.display,
                    &sl.style,
                )
            };
        }

        line_y = next_y;
        if line_idx == 0 && target_y < MARGIN {
            return 0;
        }
    }

    last_line_end
}

/// Map an editor-local click X to a source byte offset on one line that was
/// painted as literal source/display text.
fn line_hit_plain(
    engine: &TextEngine,
    raw: &str,
    start: usize,
    x: f32,
    line_x: f32,
    marker_len: usize,
    display: &str,
    st: &Style,
) -> usize {
    if x <= line_x || display.is_empty() {
        return start;
    }
    let local_x = x - line_x;
    let byte = engine.shaper().byte_for_x(display, local_x, st);
    start + (marker_len + byte).min(raw.len())
}

/// Map an editor-local click X to a source byte offset on one inline-rendered
/// line.
///
/// `display` is the structurally-stripped text (heading `#` / bullet `-` /
/// quote `>` prefixes removed by [`classify`]), but it may still contain
/// inline markup (`**bold**`, `` `code` ``, `[[wikilink]]`). When the line
/// is painted *without* the caret on it, [`draw_inline`] hides those
/// markers — so the user sees `"bold"` but `display` contains `"**bold**"`.
/// Measuring the click against `display` (with markers) gives a wrong
/// pixel→byte mapping.
///
/// Fix: walk [`wisp_core::inline_spans`] the same way `draw_inline` does,
/// measuring each span with its own style (bold spans are wider, etc.) and
/// accumulating pen-X. When the click falls inside a span, find the byte
/// within that span and map it back to the source via a parallel cursor
/// that skips markup bytes.
fn line_hit_inline(
    engine: &TextEngine,
    theme: Theme,
    raw: &str,
    start: usize,
    x: f32,
    line_x: f32,
    marker_len: usize,
    display: &str,
    st: &Style,
) -> usize {
    if x <= line_x || display.is_empty() {
        return start;
    }
    let local_x = x - line_x;

    // Walk spans left-to-right, measuring each with its own style (matching
    // draw_inline) so the pixel positions reflect what the user sees.
    let mut pen_x = 0.0_f32;
    let mut src_cursor = 0_usize; // byte cursor in `display`, advancing past markup

    for span in wisp_core::inline_spans(display) {
        if span.text.is_empty() {
            continue;
        }
        // Advance src_cursor past markup bytes (**, `, [[, ]]) until we
        // find where this span's visible text starts in `display`.
        while src_cursor < display.len() && !display[src_cursor..].starts_with(span.text.as_str()) {
            src_cursor += 1;
        }
        // Measure this span with its own style (bold/code change width).
        let mut span_st = *st;
        if span.bold {
            span_st.weight = 700.0;
        }
        if span.code {
            span_st.color = theme.muted.to_flux();
        }
        let span_w = engine.measure(&span.text, &span_st).width;

        if local_x < pen_x + span_w {
            // Click falls within this span. Find the byte within it.
            let byte_in_span = engine
                .shaper()
                .byte_for_x(&span.text, local_x - pen_x, &span_st);
            let source_byte = src_cursor + byte_in_span;
            return start + (marker_len + source_byte).min(raw.len());
        }

        pen_x += span_w;
        src_cursor += span.text.len();
    }

    // Click is past the end of the last span.
    start + raw.len()
}

fn classify<'a>(raw: &'a str, in_code: bool, theme: Theme, body_px: f32) -> Styled<'a> {
    if in_code {
        return Styled {
            display: raw,
            marker_len: 0,
            indent: 0.0,
            style: style((body_px - 2.0).max(8.0), theme.muted),
            code_bg: true,
            inline: false,
            quote: false,
            checkbox: None,
        };
    }
    let t = raw.trim_end();

    // Blockquote: a leading `>` optionally followed by a space. The bar is
    // drawn at the page margin; the text indents past it.
    if t == ">" {
        return Styled {
            display: "",
            marker_len: 1,
            indent: QUOTE_INSET,
            style: style(body_px, theme.muted),
            code_bg: false,
            inline: true,
            quote: true,
            checkbox: None,
        };
    }
    if let Some(rest) = t.strip_prefix("> ") {
        return Styled {
            display: rest,
            marker_len: t.len() - rest.len(),
            indent: QUOTE_INSET,
            style: style(body_px, theme.muted),
            code_bg: false,
            inline: true,
            quote: true,
            checkbox: None,
        };
    }

    // Heading?
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
        // Heading sizes scale from the body size so the font setting carries.
        let size = match hashes {
            1 => body_px * 1.75,
            2 => body_px * 1.35,
            _ => body_px * 1.12,
        };
        let display = t[hashes + 1..].trim_start();
        return Styled {
            display,
            marker_len: t.len() - display.len(),
            indent: 0.0,
            style: style(size, theme.text),
            code_bg: false,
            inline: false,
            quote: false,
            checkbox: None,
        };
    }

    // Bullet (possibly nested, possibly a GFM task item).
    let leading_ws = t.len() - t.trim_start().len();
    let indent_levels = (leading_ws / 2) as f32; // 2-space indent ladder
    let trimmed = t.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        let indent = BULLET_INDENT + indent_levels * NEST_INDENT;
        // Task list marker: `[ ]` or `[x]`/`[X]` followed by a space.
        if let Some(after) = rest
            .strip_prefix("[ ] ")
            .or_else(|| rest.strip_prefix("[ ]\t"))
        {
            let display = after.trim_start();
            return Styled {
                display,
                marker_len: t.len() - display.len(),
                indent,
                style: style(body_px, theme.text),
                code_bg: false,
                inline: true,
                quote: false,
                checkbox: Some(false),
            };
        }
        if let Some(after) = rest
            .strip_prefix("[x] ")
            .or_else(|| rest.strip_prefix("[X] "))
            .or_else(|| rest.strip_prefix("[x]\t"))
            .or_else(|| rest.strip_prefix("[X]\t"))
        {
            let display = after.trim_start();
            return Styled {
                display,
                marker_len: t.len() - display.len(),
                indent,
                style: style(body_px, theme.text),
                code_bg: false,
                inline: true,
                quote: false,
                checkbox: Some(true),
            };
        }
        return Styled {
            display: rest,
            marker_len: t.len() - rest.len(),
            indent,
            style: style(body_px, theme.text),
            code_bg: false,
            inline: true,
            quote: false,
            checkbox: None,
        };
    }

    // Body.
    Styled {
        display: t,
        marker_len: 0,
        indent: 0.0,
        style: style(body_px, theme.text),
        code_bg: false,
        inline: true,
        quote: false,
        checkbox: None,
    }
}

/// Draw a body line as styled inline spans (markers hidden): `**bold**` in a
/// heavier weight, `` `code` `` in the muted colour. Segments are laid out
/// left-to-right by measured advance.
fn draw_inline(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    x0: f32,
    y: f32,
    text: &str,
    base: &Style,
    theme: Theme,
) {
    let mut x = x0;
    for span in wisp_core::inline_spans(text) {
        if span.text.is_empty() {
            continue;
        }
        let mut st = *base;
        if span.bold {
            st.weight = 700.0;
        }
        if span.code {
            st.color = theme.muted.to_flux();
        }
        // Wikilinks render in the accent colour so they read as clickable.
        // (flux-text's `Style` doesn't expose underline yet — once it does,
        // we'll add one here for clearer link affordance.)
        if span.link.is_some() {
            st.color = theme.accent.to_flux();
        }
        engine.draw(canvas, x, y, &span.text, &st);
        x += engine.measure(&span.text, &st).width;
    }
}

/// Match a standalone `![alt](src)` image line, returning `(alt, src)`.
fn parse_image_line(raw: &str) -> Option<(&str, &str)> {
    let t = raw.trim();
    let rest = t.strip_prefix("![")?;
    let close_alt = rest.find("](")?;
    let alt = &rest[..close_alt];
    let src = rest[close_alt + 2..].strip_suffix(')')?;
    if src.is_empty() {
        None
    } else {
        Some((alt, src))
    }
}

fn is_heading(raw: &str) -> bool {
    let t = raw.trim_end();
    let h = t.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&h) && t.as_bytes().get(h) == Some(&b' ')
}

fn line_height(engine: &TextEngine, st: &Style) -> f32 {
    engine.measure("Ag", st).height
}

/// A GFM pipe-table block: header row, optional separator, zero or more body
/// rows. Column widths are pre-computed so every row aligns.
struct TableBlock {
    /// Source-line index of the first row (the header).
    first_line: usize,
    /// Source-line index past the last row.
    last_line_exclusive: usize,
    /// Per-row cells (header is `rows[0]`).
    rows: Vec<Vec<String>>,
    /// Pre-computed column widths in logical pixels, including cell padding.
    widths: Vec<f32>,
}

/// Paint a [`TableBlock`]. When the caret is on any of its source lines we
/// render the raw `| a | b |` text so the user can edit cell contents
/// directly; otherwise each cell is laid out in its pre-computed column.
#[allow(clippy::too_many_arguments)]
fn paint_table(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    block: &TableBlock,
    mut y: f32,
    body_px: f32,
    caret_on_table: bool,
    caret_lc: Option<(usize, usize)>,
    selection: Option<(usize, usize)>,
    start_byte: usize,
) -> f32 {
    if caret_on_table {
        // Fall back to per-line raw rendering (caret must map exactly).
        let raw_style = style(body_px, theme.text);
        for (offset, row) in block.rows.iter().enumerate() {
            let line_idx = block.first_line + offset * 1; // rows are contiguous
                                                          // Re-emit each row as `| a | b |` so the caret maps cleanly to the
                                                          // raw source bytes.
            let line = reconstruct_table_line(row);
            let lh = line_height(engine, &raw_style);
            if let Some((cl, _cc)) = caret_lc {
                if cl == line_idx {
                    // Caret column is in source-byte terms; the raw line maps
                    // 1:1, so x_for_byte on the raw line works.
                    // The caller will overwrite caret_box via the main loop,
                    // but the main loop is bypassed for table lines — so we
                    // draw a placeholder here too.
                    // (The caret is drawn below in the main loop after the
                    // table is painted; for now just keep the line.)
                }
            }
            let _ = selection;
            engine.draw(canvas, MARGIN, y, &line, &raw_style);
            y += lh + TABLE_GAP;
        }
        return y;
    }

    let header_style = Style {
        weight: 700.0,
        ..style(body_px, theme.text)
    };
    let body_style = style(body_px, theme.text);
    let total_w: f32 = block.widths.iter().sum();
    let row_h = line_height(engine, &header_style).max(line_height(engine, &body_style));

    for (row_i, row) in block.rows.iter().enumerate() {
        let is_header = row_i == 0;
        let st = if is_header { header_style } else { body_style };
        let mut x = MARGIN;
        // Tinted row background so the table reads as a unit.
        let bg = if is_header {
            theme.code_bg.to_flux()
        } else {
            theme.muted.with_alpha(20).to_flux()
        };
        canvas.fill_rect(MARGIN, y, total_w, row_h, bg);
        for (col_i, cell) in row.iter().enumerate() {
            if col_i >= block.widths.len() {
                break;
            }
            let w = block.widths[col_i];
            engine.draw(canvas, x + TABLE_CELL_PAD, y, cell, &st);
            // Vertical separator between cells.
            if col_i + 1 < row.len() {
                canvas.fill_rect(
                    x + w - 1.0,
                    y,
                    1.0,
                    row_h,
                    theme.muted.with_alpha(40).to_flux(),
                );
            }
            x += w;
        }
        let _ = start_byte;
        y += row_h + TABLE_GAP;
    }
    y
}

/// Reconstruct the source form `| a | b |` from a parsed cell list.
fn reconstruct_table_line(cells: &[String]) -> String {
    let mut s = String::from("| ");
    for (i, c) in cells.iter().enumerate() {
        if i > 0 {
            s.push_str(" | ");
        }
        s.push_str(c);
    }
    s.push_str(" |");
    s
}

/// Pre-scan `body` and return a map of `line_idx -> &TableBlock` so the main
/// paint loop can detect when it enters a table region.
fn scan_tables(body: &str, engine: &TextEngine, body_px: f32, theme: Theme) -> Vec<TableBlock> {
    let lines: Vec<&str> = body.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        // A table starts where a `|...|` row is followed by a `|---|---|` row.
        if let Some(cells) = parse_table_row(lines[i]) {
            if i + 1 < lines.len() && is_table_separator(lines[i + 1]) {
                let col_count = cells.len();
                let mut rows: Vec<Vec<String>> = vec![cells];
                let mut j = i + 2;
                while j < lines.len() {
                    if let Some(c) = parse_table_row(lines[j]) {
                        if c.len() == col_count || c.len() + 1 == col_count {
                            rows.push(c);
                            j += 1;
                            continue;
                        }
                    }
                    break;
                }
                // Compute column widths from the widest cell in any row,
                // including padding on both sides.
                let cell_style = style(body_px, theme.text);
                let mut widths = vec![0.0f32; col_count];
                for row in &rows {
                    for (k, cell) in row.iter().enumerate() {
                        if k >= col_count {
                            break;
                        }
                        let m = engine.measure(cell, &cell_style).width;
                        if m > widths[k] {
                            widths[k] = m;
                        }
                    }
                }
                for w in &mut widths {
                    *w += 2.0 * TABLE_CELL_PAD;
                }
                blocks.push(TableBlock {
                    first_line: i,
                    last_line_exclusive: j,
                    rows,
                    widths,
                });
                i = j;
                continue;
            }
        }
        i += 1;
    }
    blocks
}

/// Split a `| a | b |` row into its trimmed cells. Returns `None` if the line
/// is not a table row (must contain a `|`).
fn parse_table_row(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    if !t.starts_with('|') || t.len() < 2 {
        return None;
    }
    // Strip the leading and trailing bar, then split on `|`.
    let inner = t.trim_start_matches('|').trim_end_matches('|');
    if !inner.contains('|') && inner.trim().is_empty() {
        return None;
    }
    Some(inner.split('|').map(|c| c.trim().to_string()).collect())
}

/// A table separator row: `| --- | :--: | ---: |` etc. Each cell is `-`* with
/// optional `:` alignment markers (currently ignored for alignment).
fn is_table_separator(line: &str) -> bool {
    let Some(cells) = parse_table_row(line) else {
        return false;
    };
    if cells.is_empty() {
        return false;
    }
    cells.iter().all(|c| {
        let s = c.replace(':', "-");
        !s.is_empty() && s.bytes().all(|b| b == b'-')
    })
}

/// `(line_index, byte_column)` of byte offset `caret`.
fn line_col(body: &str, caret: usize) -> (usize, usize) {
    let c = caret.min(body.len());
    let before = &body[..c];
    let line = before.bytes().filter(|&b| b == b'\n').count();
    let start = before.rfind('\n').map(|n| n + 1).unwrap_or(0);
    (line, c - start)
}

/// Source lines as `(start_byte, text_without_newline)`, including a trailing
/// empty line when the body ends with a newline (or is empty) so the caret can
/// rest there.
fn source_lines(body: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0usize;
    body.split('\n').map(move |line| {
        let start = offset;
        offset += line.len() + 1; // + the '\n' that split removed
        (start, line)
    })
}

/// A sample note used by the demo paths when no real store note is given.
pub const SAMPLE: &str = "\
# Welcome to wisp

Just start writing. The **Markdown** is the document.

## Capture is instant

No file dialogs. No folders to maintain. Notes are **managed for you**,
so you can chase an idea the moment it lands. Type `code` inline, too.

### Lists, quotes, and tables

- A bullet item
  - A nested bullet
  - Another nested item
- [ ] An open task
- [x] A finished task

> A blockquote draws a soft left bar and muted text — perfect for
> callouts or pull-quotes.

| Feature      | Status |
|--------------|:------:|
| Headings     |  yes   |
| Tasks        |  yes   |
| Tables       |  yes   |

### Code, too

```rust
fn spark() -> Idea {
    Idea::new()
}
```

That is the whole pitch: open it, and write.";
