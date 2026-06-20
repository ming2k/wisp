//! Painting a note page onto a flux canvas — shared by the headless
//! (render-to-PNG) and windowed paths.
//!
//! The painter is line-based so it can place the caret exactly: it tracks each
//! source line's byte offset, styles it by its Markdown role, and — when a
//! line holds the caret — measures the prefix to position the insertion bar.
//! (The structured block model in `wisp_core::doc` is used for export/search;
//! this is the editing layout.)

use std::collections::HashMap;

use wisp_render::{flux, style, Family, ImageCache, Rgba, Style, TextEngine, Theme};

/// Mono family pinning for code runs. Body text inherits the engine-wide
/// default family (see `TextEngine::set_default_family`); code always
/// renders monospace regardless of the chosen body family.
const MONO: Family = Family::FLUX_TEXT_FAMILY_MONO;

/// An IME pre-edit string and the byte range of the caret within it
/// (`None` = hidden caret). Rendered at the caret position with an underline.
#[derive(Debug, Clone, Copy)]
pub struct Preedit<'a> {
    pub text: &'a str,
    pub caret: Option<(usize, usize)>,
}

/// Left/right text margin, logical pixels.
pub const MARGIN: f32 = 40.0;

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
/// Right edge of the code-block line-number gutter, logical pixels from the
/// page margin. Numbers are right-aligned to this x.
const CODE_GUTTER_X: f32 = MARGIN - 16.0;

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
}

impl Layout {
    /// A neutral default matching the historic hard-coded metrics; used by the
    /// headless / diagnostic render paths that do not load user settings.
    pub const DEFAULT: Layout = Layout {
        body_px: BODY_PX,
        line_mult: 1.5,
        code_line_numbers: false,
        show_invisibles: false,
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
    /// Render a list bullet before the text. Kept separate from `indent`
    /// because blockquotes also indent their text.
    bullet: bool,
}

/// Geometry reported back from a paint, in absolute (unscrolled) coordinates.
pub struct PageMetrics {
    /// Total content height — the y just past the last line.
    pub content_height: f32,
    /// Absolute y of the caret's line top, if a caret was drawn. Used by
    /// the deferred caret-auto-scroll-into-view logic.
    #[allow(dead_code)]
    pub caret_y: Option<f32>,
    /// Height of the caret's line.
    #[allow(dead_code)]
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

/// A fenced code block identified during a pre-scan of the body. The main
/// paint loop uses this for two things: (1) drawing one continuous background
/// bar that spans every content line *and* the gaps between them (the old
/// single-pass loop left visible seams between lines); (2) deferring the
/// code-block "look" until the user moves the caret off the opening fence —
/// while the caret sits on ` ```lang ` the block paints as raw source so the
/// fence can be edited without the rendering snapping in mid-keystroke.
struct CodeBlock {
    /// Source-line index of the opening ` ``` ` fence.
    open_line: usize,
    /// One past the last content line. Equals `close_line` when the block is
    /// terminated; otherwise the total line count (unterminated fence).
    content_end: usize,
    /// Source-line index of the closing ` ``` ` fence, if present.
    close_line: Option<usize>,
    /// `false` when the caret is on the opening fence — the block paints as
    /// raw source until the caret leaves.
    active: bool,
}

impl CodeBlock {
    /// First content-line index (the line after the opening fence).
    fn content_first(&self) -> usize {
        self.open_line + 1
    }

    /// Last source-line index that belongs to this block — the closing fence
    /// when terminated, otherwise the final content line (or the opening
    /// fence itself for an empty unterminated block).
    fn last_line(&self) -> usize {
        self.close_line
            .unwrap_or_else(|| self.content_end.saturating_sub(1))
            .max(self.open_line)
    }
}

/// Per-line role within a code block, looked up by source-line index during
/// the single paint/hit-test pass.
#[derive(Clone, Copy)]
enum CodeLineStatus {
    /// Not part of any code block.
    None,
    /// The opening ` ``` ` fence of block `idx`.
    Opening(usize),
    /// A content line of block `idx`.
    Content(usize),
    /// The closing ` ``` ` fence of block `idx`.
    Closing(usize),
}

/// Scan `body` for fenced code blocks. `caret_line` marks a block inactive
/// when the caret sits on its opening fence, so the renderer can defer the
/// code-block look until the user commits the fence (Enter).
fn scan_code_blocks(body: &str, caret_line: Option<usize>) -> Vec<CodeBlock> {
    let lines: Vec<&str> = body.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim_start().starts_with("```") {
            let mut j = i + 1;
            while j < lines.len() && !lines[j].trim_start().starts_with("```") {
                j += 1;
            }
            let close_line = if j < lines.len() { Some(j) } else { None };
            let content_end = close_line.unwrap_or(lines.len());
            // A block is active unless the caret is on its opening fence.
            let active = caret_line != Some(i);
            blocks.push(CodeBlock {
                open_line: i,
                content_end,
                close_line,
                active,
            });
            i = if close_line.is_some() {
                j + 1
            } else {
                lines.len()
            };
        } else {
            i += 1;
        }
    }
    blocks
}

/// Build a per-source-line lookup of code-block roles from a scan.
fn code_line_status(body: &str, blocks: &[CodeBlock]) -> Vec<CodeLineStatus> {
    let line_count = body.split('\n').count();
    let mut status = vec![CodeLineStatus::None; line_count];
    for (idx, cb) in blocks.iter().enumerate() {
        if cb.open_line < line_count {
            status[cb.open_line] = CodeLineStatus::Opening(idx);
        }
        for slot in &mut status[cb.content_first()..cb.content_end.min(line_count)] {
            *slot = CodeLineStatus::Content(idx);
        }
        if let Some(cl) = cb.close_line {
            if cl < line_count {
                status[cl] = CodeLineStatus::Closing(idx);
            }
        }
    }
    status
}

/// Paint a note body, scrolled up by `scroll_y` pixels. If `caret` is
/// `Some(byte_offset)`, that position drives caret-line marker reveal and
/// geometry; the insertion bar itself is only drawn when `caret_visible` is
/// true. If `selection` is `Some((lo, hi))`, the byte range `[lo, hi)` is
/// highlighted. If `preedit` is `Some`, its text is drawn at the caret with an
/// underline. `highlights` are additional byte ranges drawn behind the text in
/// their own colour — find matches, currently. Returns page geometry (in
/// absolute coordinates) for scroll clamping and caret-tracking.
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
    layout: &Layout,
    caret_visible: bool,
) -> PageMetrics {
    let body_px = layout.body_px;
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

    // Pre-scan fenced code blocks. Each block's per-line role is looked up
    // during the single paint pass for two reasons: (1) the code background
    // is one continuous bar across every content line plus the gaps between
    // them, drawn per-line with bar height that bridges the line gap so the
    // bars tile into a single surface; (2) a block whose opening fence holds
    // the caret is "uncommitted" and paints as raw source until the caret
    // leaves — so ` ```lang ` only snaps into a rendered code block on Enter.
    let code_blocks = scan_code_blocks(body, caret_lc.map(|(l, _)| l));
    let code_status = code_line_status(body, &code_blocks);

    // Collect source lines so the inactive-block painter can index by line.
    let source: Vec<(usize, &str)> = source_lines(body).collect();

    let mut y = MARGIN - scroll_y;
    // Per-block syntect state. Held outside the loop so consecutive code
    // lines share parse state (multi-line comments, etc.).
    let mut highlighter: Option<crate::syntax::HighlightLines<'static>> = None;
    let mut caret_box: Option<(f32, f32, f32)> = None; // x, y, text height

    for (line_idx, &(start, raw)) in source.iter().enumerate() {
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
                    layout,
                    on_caret_table,
                    caret_lc,
                    selection,
                    start,
                );
            }
            continue;
        }

        // Code-block roles come from the pre-scan, not a toggle: the scan
        // already paired opening/closing fences and marked blocks inactive
        // when the caret sits on the opening fence.
        let cs = code_status
            .get(line_idx)
            .copied()
            .unwrap_or(CodeLineStatus::None);
        let cb_idx = match cs {
            CodeLineStatus::Opening(i)
            | CodeLineStatus::Content(i)
            | CodeLineStatus::Closing(i) => Some(i),
            CodeLineStatus::None => None,
        };

        // Inactive block (caret on its opening fence): paint the whole block
        // as raw source in one pass; its remaining lines are skipped below.
        if cb_idx.is_some_and(|i| !code_blocks[i].active) {
            if let CodeLineStatus::Opening(idx) = cs {
                y = paint_code_block_raw(
                    canvas,
                    engine,
                    theme,
                    &code_blocks[idx],
                    &source,
                    y,
                    layout,
                    caret_lc,
                    selection,
                    highlights,
                    &mut caret_box,
                );
            }
            continue;
        }

        // Active fence: toggle the highlighter and paint the fence as a faint
        // marker. The continuous code background is drawn per content-line
        // (see below) with a height that bridges the line gap, so consecutive
        // bars tile into a single uninterrupted surface.
        if raw.trim_start().starts_with("```") {
            let st = style(code_px, theme.muted).with_family(MONO);
            let lh = layout.lh(engine, &st);
            match cs {
                CodeLineStatus::Opening(_) => {
                    // Capture the language hint (the text after the three
                    // backticks, trimmed) and start a fresh highlighter.
                    let lang = raw
                        .trim_start()
                        .strip_prefix("```")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    highlighter = Some(match lang.as_deref() {
                        Some(l) => crate::syntax::begin(l, theme.is_dark()),
                        None => crate::syntax::begin("", theme.is_dark()),
                    });
                }
                CodeLineStatus::Closing(_) => {
                    highlighter = None;
                }
                _ => {}
            }
            if Some(line_idx) == caret_lc.map(|(l, _)| l) {
                caret_box = Some((MARGIN, y, layout.text_h(engine, &st)));
            }
            y += lh + LINE_GAP * 0.5;
            continue;
        }

        // Content lines of an active block are in code mode.
        let code_content_idx = match cs {
            CodeLineStatus::Content(i) => Some(i),
            _ => None,
        };
        let in_code = code_content_idx.is_some();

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
        let lh = layout.lh(engine, &sl.style);
        let x = MARGIN + sl.indent;

        // When the caret is on a marker-bearing line (heading, bullet, task
        // item, quote), show the *raw* source so the user can edit the
        // markup. Otherwise paint the marker glyph / bar and the stripped
        // display text.
        let reveal_markers = on_caret_line && sl.marker_len > 0;

        if sl.code_bg {
            // Code-block background. Each content line draws a bar tall
            // enough to bridge the line gap below it, so consecutive bars
            // tile into one continuous surface (no seams between lines).
            // Half a gap of padding above and below gives the block a small
            // top/bottom margin while keeping the bars edge-to-edge.
            canvas.fill_rect(
                MARGIN - 12.0,
                y - LINE_GAP / 2.0,
                content_w + 24.0,
                lh + LINE_GAP,
                theme.code_bg.to_flux(),
            );
        }
        if let Some(i) = code_content_idx {
            if layout.code_line_numbers {
                // Right-aligned line number in a narrow gutter to the left of
                // the code background. Counting starts at 1 for the first
                // content line of the block.
                let ordinal = (line_idx - code_blocks[i].content_first() + 1) as u32;
                let num = ordinal.to_string();
                let gstyle = style((body_px - 2.0).max(8.0), theme.muted).with_family(MONO);
                let w = engine.measure(&num, &gstyle).width;
                engine.draw(canvas, CODE_GUTTER_X - w, y, &num, &gstyle);
            }
        }
        if sl.quote && !reveal_markers {
            // Blockquote: a tinted vertical bar at the page margin.
            let quote_h = layout.text_h(engine, &sl.style);
            canvas.fill_rect(
                MARGIN,
                y - 1.0,
                QUOTE_BAR_W,
                quote_h + 2.0,
                theme.muted.with_alpha(80).to_flux(),
            );
        }
        if sl.bullet && !reveal_markers {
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
            let sel_h = layout.text_h(engine, &sl.style);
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
                    sel_h,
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
                    layout.text_h(engine, &sl.style),
                    sel_marker_len,
                    sel_draw,
                    &sl.style,
                    theme.selection.to_flux(),
                    lo,
                    hi,
                );
            }
        }

        // Right edge of the drawn text on this line, when it is a trimmed
        // prose line (used by the show-invisibles indicator). `None` for code
        // and caret lines, where trailing whitespace is not the concern.
        let mut prose_end_x: Option<f32> = None;

        if !sl.display.is_empty() || reveal_markers {
            if reveal_markers {
                // Caret line on a marker-bearing block: paint the raw source
                // verbatim so `#`, `-`, `[ ]`, `>` etc. are editable.
                engine.draw(canvas, MARGIN, y, raw, &sl.style);
            } else if sl.inline && !on_caret_line {
                // Inactive line: hide markers, apply bold / code styling.
                let end_x = draw_inline(canvas, engine, x, y, sl.display, &sl.style, theme);
                prose_end_x = Some(end_x);
            } else if in_code && !on_caret_line && highlighter.is_some() {
                // Highlighted code line: tint each syntect run, falling back
                // to the line style when the run has no colour of its own.
                // The `is_some()` guard above guarantees this is `Some`; the
                // lint is silenced locally because the guard lives in the
                // `else if` condition, not an adjacent `if`.
                #[allow(clippy::unnecessary_unwrap)]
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
                if !on_caret_line {
                    prose_end_x = Some(x + engine.measure(sl.display, &sl.style).width);
                }
            }
        }

        // Trailing-whitespace indicator (show-invisibles). The displayed prose
        // text is right-trimmed, so a dot per stripped whitespace char starts
        // at the right edge of the drawn glyphs.
        if layout.show_invisibles {
            if let Some(end_x) = prose_end_x {
                let trailing = raw.chars().rev().take_while(|c| c.is_whitespace()).count();
                draw_trailing_ws(
                    canvas,
                    engine,
                    end_x,
                    y,
                    trailing,
                    &sl.style,
                    theme.muted.with_alpha(120).to_flux(),
                );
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
                caret_box = Some((caret_x_base + offset, y, layout.text_h(engine, &sl.style)));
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
        let preedit_active = preedit.is_some_and(|p| !p.text.is_empty());
        if !preedit_active && caret_visible {
            let caret = Rgba::hex(0x3B82F6);
            canvas.fill_rect(cx, cy, 2.0, ch, caret.to_flux());
        }
    }

    // IME pre-edit text drawn at the caret with an underline and the IME's
    // own caret indicator at the composition cursor position.
    if let (Some(preedit), Some((cx, cy, _))) = (preedit, caret_box) {
        if !preedit.text.is_empty() {
            let st = style(body_px.max(8.0), theme.text);
            let m = engine.measure(preedit.text, &st);
            // Underline one pixel thick, just under the baseline.
            let underline_y = cy + m.height - 2.0;
            canvas.fill_rect(cx, underline_y, m.width, 1.0, theme.text.to_flux());
            // A short bar at the IME caret position within the preedit, if
            // the IME reported one. This is what moves when the user presses
            // arrow keys inside the composition (the IME updates the caret
            // range and sends a new Preedit event).
            if let Some((lo, hi)) = preedit.caret {
                let x_lo = engine.shaper().x_for_byte(preedit.text, lo, &st);
                let x_hi = engine.shaper().x_for_byte(preedit.text, hi, &st);
                let w = (x_hi - x_lo).max(2.0);
                canvas.fill_rect(cx + x_lo, cy, w, m.height, Rgba::hex(0x3B82F6).to_flux());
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
/// classification; `x`/`y`/`h` are its pixel position and highlight height.
#[allow(clippy::too_many_arguments)]
fn paint_line_selection(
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

/// Map an editor-local click to a source byte offset using the same line
/// layout as [`paint_note`].
#[allow(clippy::too_many_arguments)]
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
    layout: &Layout,
) -> usize {
    let body_px = layout.body_px;
    let content_w = (page_w - MARGIN * 2.0).max(0.0);
    let code_px = (body_px - 2.0).max(8.0);
    let target_y = y + scroll_y;
    let caret_lc = caret.map(|c| line_col(body, c));

    // Same code-block pre-scan as `paint_note`: click mapping must follow
    // the painted layout, including the inactive-block raw-source fallback.
    let code_blocks = scan_code_blocks(body, caret_lc.map(|(l, _)| l));
    let code_status = code_line_status(body, &code_blocks);
    let source: Vec<(usize, &str)> = source_lines(body).collect();

    let mut line_y = MARGIN;
    let mut last_line_end = body.len();

    for (line_idx, &(start, raw)) in source.iter().enumerate() {
        let line_end = start + raw.len();
        last_line_end = line_end.min(body.len());

        // Code-block role from the pre-scan (matches paint_note's layout).
        let cs = code_status
            .get(line_idx)
            .copied()
            .unwrap_or(CodeLineStatus::None);
        let cb_idx = match cs {
            CodeLineStatus::Opening(i)
            | CodeLineStatus::Content(i)
            | CodeLineStatus::Closing(i) => Some(i),
            CodeLineStatus::None => None,
        };

        // Inactive block: the click lands in raw-source territory. Resolve
        // it against the block's lines in one pass at the opening; the
        // block's remaining lines are skipped here.
        if cb_idx.is_some_and(|i| !code_blocks[i].active) {
            if let CodeLineStatus::Opening(idx) = cs {
                return hit_test_code_block_raw(
                    engine,
                    theme,
                    &code_blocks[idx],
                    &source,
                    line_y,
                    target_y,
                    x,
                    layout,
                );
            }
            continue;
        }

        // Active fence: advance past it; a click on the fence maps to raw.
        if raw.trim_start().starts_with("```") {
            let st = style(code_px, theme.muted).with_family(MONO);
            let lh = layout.lh(engine, &st);
            let next_y = line_y + lh + LINE_GAP * 0.5;
            if target_y < next_y {
                return line_hit_plain(engine, raw, start, x, MARGIN, 0, raw, &st);
            }
            line_y = next_y;
            continue;
        }

        let on_caret_line = caret_lc.map(|(l, _)| l) == Some(line_idx);
        let in_code = matches!(cs, CodeLineStatus::Content(_));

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
        let lh = layout.lh(engine, &sl.style);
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

/// Hit-test an inactive code block (caret on its opening fence). Mirrors
/// [`paint_code_block_raw`]: every line renders as raw source with the body
/// style, so the click maps directly against each line's raw bytes at the
/// page margin. The vertical advance must match the painter exactly or
/// clicks would drift off the line the user sees.
#[allow(clippy::too_many_arguments)]
fn hit_test_code_block_raw(
    engine: &TextEngine,
    theme: Theme,
    block: &CodeBlock,
    source: &[(usize, &str)],
    mut line_y: f32,
    target_y: f32,
    x: f32,
    layout: &Layout,
) -> usize {
    let body_px = layout.body_px;
    let st = style(body_px, theme.text).with_family(MONO);
    let lh = layout.lh(engine, &st);
    let last = block.last_line();
    for line_idx in block.open_line..=last {
        let (start, raw) = source.get(line_idx).copied().unwrap_or((0, ""));
        let mut next_y = line_y + lh;
        if raw.trim().is_empty() {
            next_y += body_px * 0.4;
        } else {
            next_y += LINE_GAP;
        }
        if target_y < next_y {
            return line_hit_plain(engine, raw, start, x, MARGIN, 0, raw, &st);
        }
        line_y = next_y;
    }
    // Past the block's last line: end of that line.
    let (start, raw) = source.get(last).copied().unwrap_or((0, ""));
    start + raw.len()
}

/// Map an editor-local click X to a source byte offset on one line that was
/// painted as literal source/display text.
#[allow(clippy::too_many_arguments)]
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
#[allow(clippy::too_many_arguments)]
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
            style: style((body_px - 2.0).max(8.0), theme.muted).with_family(MONO),
            code_bg: true,
            inline: false,
            quote: false,
            checkbox: None,
            bullet: false,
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
            bullet: false,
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
            bullet: false,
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
            bullet: false,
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
                bullet: false,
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
                bullet: false,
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
            bullet: true,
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
        bullet: false,
    }
}

/// Draw a body line as styled inline spans (markers hidden): `**bold**` in a
/// heavier weight, `` `code` `` in the muted colour. Segments are laid out
/// left-to-right by measured advance. Returns the final pen x (the right edge
/// of the last drawn span), used by the trailing-whitespace indicator.
fn draw_inline(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    x0: f32,
    y: f32,
    text: &str,
    base: &Style,
    theme: Theme,
) -> f32 {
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
        // (`flux::text`'s `Style` doesn't expose underline yet — once it does,
        // we'll add one here for clearer link affordance.)
        if span.link.is_some() {
            st.color = theme.accent.to_flux();
        }
        engine.draw(canvas, x, y, &span.text, &st);
        x += engine.measure(&span.text, &st).width;
    }
    x
}

/// Draw a faint `·` under each trailing whitespace character, starting at
/// `start_x`. Used by the show-invisibles setting on prose lines (whose
/// displayed text is already right-trimmed, so `start_x` is the right edge of
/// the last visible glyph).
fn draw_trailing_ws(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    start_x: f32,
    y: f32,
    count: usize,
    base: &Style,
    color: u32,
) {
    if count == 0 {
        return;
    }
    let mut st = *base;
    st.color = color;
    let step = engine.measure(" ", base).width.max(2.0);
    let glyph = "\u{00B7}"; // middot
    let mut px = start_x;
    for _ in 0..count {
        engine.draw(canvas, px, y, glyph, &st);
        px += step;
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
    layout: &Layout,
    caret_on_table: bool,
    caret_lc: Option<(usize, usize)>,
    selection: Option<(usize, usize)>,
    start_byte: usize,
) -> f32 {
    let body_px = layout.body_px;
    if caret_on_table {
        // Fall back to per-line raw rendering (caret must map exactly).
        let raw_style = style(body_px, theme.text);
        for (offset, row) in block.rows.iter().enumerate() {
            let line_idx = block.first_line + offset; // rows are contiguous
                                                      // Re-emit each row as `| a | b |` so the caret maps cleanly to the
                                                      // raw source bytes.
            let line = reconstruct_table_line(row);
            let lh = layout.lh(engine, &raw_style);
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
    let row_h = layout
        .lh(engine, &header_style)
        .max(layout.lh(engine, &body_style));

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

/// Paint an inactive code block (caret on its opening fence) as raw source
/// text — no code background, no syntax highlighting, no muted code style.
/// Every line from the opening fence through the closing fence (or end of
/// body) renders with the body style, so the user can freely edit the fence
/// and language hint without the rendering snapping in mid-keystroke. Lines
/// inside the block that would otherwise be misread as Markdown (a `#`
/// shell comment becoming a heading, a `-` becoming a bullet) stay verbatim.
/// Once the caret leaves the opening fence the block becomes active and the
/// main loop renders it with the continuous background and highlighting.
#[allow(clippy::too_many_arguments)]
fn paint_code_block_raw(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    block: &CodeBlock,
    source: &[(usize, &str)],
    mut y: f32,
    layout: &Layout,
    caret_lc: Option<(usize, usize)>,
    selection: Option<(usize, usize)>,
    highlights: &[Highlight],
    caret_box: &mut Option<(f32, f32, f32)>,
) -> f32 {
    let body_px = layout.body_px;
    let st = style(body_px, theme.text).with_family(MONO);
    let lh = layout.lh(engine, &st);
    let sel_h = layout.text_h(engine, &st);
    let last = block.last_line();

    for line_idx in block.open_line..=last {
        let (start, raw) = source.get(line_idx).copied().unwrap_or((0, ""));
        let line_end = start + raw.len();

        // Selection on this raw line (drawn before the text so glyphs sit
        // on top of the fill).
        if let Some((sel_lo, sel_hi)) = selection {
            if sel_lo < line_end && sel_hi > start {
                paint_line_selection(
                    canvas,
                    engine,
                    raw,
                    start,
                    MARGIN,
                    y,
                    sel_h,
                    0,
                    raw,
                    &st,
                    theme.selection.to_flux(),
                    sel_lo.max(start),
                    sel_hi.min(line_end),
                );
            }
        }
        // Find highlights, layered under the selection (same as the main loop).
        for hl in highlights
            .iter()
            .filter(|h| h.lo < line_end && h.hi > start)
        {
            paint_line_selection(
                canvas,
                engine,
                raw,
                start,
                MARGIN,
                y,
                sel_h,
                0,
                raw,
                &st,
                hl.color,
                hl.lo.max(start),
                hl.hi.min(line_end),
            );
        }

        if !raw.is_empty() {
            engine.draw(canvas, MARGIN, y, raw, &st);
        }

        if let Some((cl, cc)) = caret_lc {
            if cl == line_idx {
                let offset = engine.shaper().x_for_byte(raw, cc, &st);
                *caret_box = Some((MARGIN + offset, y, layout.text_h(engine, &st)));
            }
        }

        // Vertical advance mirrors a body paragraph so layout stays
        // predictable while the block is uncommitted.
        y += lh;
        if raw.trim().is_empty() {
            y += body_px * 0.4;
        } else {
            y += LINE_GAP;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_pairs_opening_and_closing_fences() {
        // ```\nfoo\n```  → block on line 0, close on line 2, content on line 1.
        let blocks = scan_code_blocks("```\nfoo\n```\nafter", None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].open_line, 0);
        assert_eq!(blocks[0].close_line, Some(2));
        assert_eq!(blocks[0].content_end, 2);
        assert!(blocks[0].active);
    }

    #[test]
    fn unterminated_fence_extends_to_end() {
        // No closing fence: content runs to the last line, close_line is None.
        let blocks = scan_code_blocks("```\nstuck\nmore", None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].open_line, 0);
        assert_eq!(blocks[0].close_line, None);
        assert_eq!(blocks[0].content_end, 3); // total lines
    }

    #[test]
    fn empty_code_block_has_no_content() {
        // Consecutive fences: open on 0, close on 1 — zero content lines.
        let blocks = scan_code_blocks("```\n```\n", None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].open_line, 0);
        assert_eq!(blocks[0].close_line, Some(1));
        assert_eq!(blocks[0].last_line(), 1);
    }

    #[test]
    fn caret_on_opening_fence_marks_block_inactive() {
        // Caret on line 0 (the opening fence) → block is inactive.
        let blocks = scan_code_blocks("```sh\ncode\n```", Some(0));
        assert!(!blocks[0].active);
        // Caret anywhere else (including inside the block) → active.
        let blocks = scan_code_blocks("```sh\ncode\n```", Some(1));
        assert!(blocks[0].active);
        let blocks = scan_code_blocks("```sh\ncode\n```", Some(2));
        assert!(blocks[0].active);
    }

    #[test]
    fn multiple_blocks_pair_independently() {
        // Two separate code blocks don't bleed into each other.
        let body = "```\na\n```\ntext\n```\nb\n```";
        let blocks = scan_code_blocks(body, None);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].open_line, 0);
        assert_eq!(blocks[0].close_line, Some(2));
        assert_eq!(blocks[1].open_line, 4);
        assert_eq!(blocks[1].close_line, Some(6));
    }

    #[test]
    fn code_line_status_tags_every_role() {
        // 0=opening, 1=content, 2=closing, 3=none.
        let blocks = scan_code_blocks("```\nx\n```\nplain", None);
        let status = code_line_status("```\nx\n```\nplain", &blocks);
        assert!(matches!(status[0], CodeLineStatus::Opening(0)));
        assert!(matches!(status[1], CodeLineStatus::Content(0)));
        assert!(matches!(status[2], CodeLineStatus::Closing(0)));
        assert!(matches!(status[3], CodeLineStatus::None));
    }

    #[test]
    fn blockquote_indent_does_not_render_as_bullet() {
        let st = classify("> zhege", false, Theme::light(), BODY_PX);
        assert!(st.quote);
        assert!(!st.bullet);
        assert_eq!(st.display, "zhege");
    }

    #[test]
    fn list_item_renders_bullet_marker() {
        let st = classify("- zhege", false, Theme::light(), BODY_PX);
        assert!(!st.quote);
        assert!(st.bullet);
        assert_eq!(st.display, "zhege");
    }

    #[test]
    fn last_line_handles_unterminated_block() {
        // Unterminated block: last_line falls back to the final content line.
        let blocks = scan_code_blocks("```\na\nb", None);
        assert_eq!(blocks[0].last_line(), 2);
    }
}
