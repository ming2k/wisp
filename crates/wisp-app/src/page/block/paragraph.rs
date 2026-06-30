//! Paragraph blocks: scan + paint + hit-test.
//!
//! A paragraph is a maximal run of consecutive body lines (no markers, no
//! code, no images, no headings, no bullets). It renders as a single inline
//! flow: source lines are joined with a one-byte `\x01` placeholder and
//! soft-wrapped. The `\x01` always renders as a space (CommonMark soft break).
//!
//! ## Newline model (Typora-style)
//!
//! `\n` is **implicit and invisible** — the cursor never sees a `\n` glyph.
//!
//! - A single `\n` between two body lines is a soft break: it joins into the
//!   paragraph's inline flow as a space.
//! - `\n\n` (a blank line) is a paragraph break: the paragraph painter adds
//!   [`PARA_GAP`] after its last visual line. Blank lines themselves are
//!   invisible (zero advance) — they exist in the source data but take no
//!   visual space.
//!
//! The caret at a `\n` byte renders at the end of the adjacent text (via the
//! trailing `\x01` placeholder), not as a separate traversable entity.
//!
//! Inline markup reveal is shared with every other non-code line kind via
//! [`crate::page::inline::render_inline_with_reveal`]: see that function's
//! docs for the per-element adjacency model.

use wisp_render::{flux, style, Style, TextEngine, Theme, WrappedLine};

use super::code::{byte_line_starts, byte_to_line};
use crate::page::block::code::CodeLineStatus;
use crate::page::common::{Highlight, Layout, MARGIN, PARA_GAP};
use crate::page::inline::{is_body_line, render_inline_with_reveal};

/// A paragraph: a maximal run of consecutive body lines (no markers, no
/// code, no images, no headings, no bullets).
pub(crate) struct ParagraphBlock {
    /// Source-line index of the first body line in the paragraph.
    pub(crate) first_line: usize,
    /// One past the last source-line index.
    pub(crate) last_line_exclusive: usize,
}

impl ParagraphBlock {
    /// Number of source lines in this paragraph.
    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.last_line_exclusive - self.first_line
    }

    /// Whether source-line `line_idx` falls inside this paragraph.
    pub(crate) fn contains(&self, line_idx: usize) -> bool {
        line_idx >= self.first_line && line_idx < self.last_line_exclusive
    }
}

/// Join a paragraph's source lines into a single string with `\x01`
/// placeholders (each renders as a space — a CommonMark soft break). A
/// trailing `\x01` is appended when another source line follows the
/// paragraph, so the caret at the terminating `\n` renders at the end of
/// the text. Returns `(joined, para_src_lo)` where `para_src_lo` is the
/// source byte offset of `joined[0]`.
fn join_paragraph_source(block: &ParagraphBlock, source: &[(usize, &str)]) -> (String, usize) {
    let mut joined = String::new();
    let para_src_lo = source[block.first_line].0;
    for (i, &(_, raw)) in source[block.first_line..block.last_line_exclusive]
        .iter()
        .enumerate()
    {
        if i > 0 {
            let prev_raw = source[block.first_line + i - 1].1;
            // CommonMark hard breaks: two spaces or a backslash at the end of the line.
            if prev_raw.ends_with("  ") || prev_raw.ends_with('\\') {
                joined.push('\n');
            } else {
                joined.push('\x01');
            }
        }
        joined.push_str(raw);
    }
    if block.last_line_exclusive < source.len() {
        joined.push('\x01');
    }
    (joined, para_src_lo)
}

/// Wrap a paragraph's joined source using the *drawn* representation's
/// widths, so line breaks match what the painter actually draws (hidden
/// inline markup, bold weight) rather than the raw source bytes. The drawn
/// widths come from one measure-only pass of the inline renderer over the
/// whole paragraph — the same measure logic that paints each line — so wrap
/// and paint cannot disagree about a line's width.
///
/// Breaking is Knuth-Plass (whole-paragraph optimal via
/// [`TextEngine::wrap_optimal_with`]), so the paragraph is balanced rather
/// than greedily filled — avoiding, e.g., a single word stranded on the
/// final line. It falls back to greedy for pathological length.
///
/// The caret line draws its markup revealed (wider); it is wrapped against
/// the hidden width like every other line, so it may sit slightly fuller
/// while the caret is on it. That is the same transient reveal behaviour the
/// editor already accepts (Typora-style), and it self-corrects as the caret
/// moves.
fn wrap_paragraph(
    engine: &TextEngine,
    theme: Theme,
    joined: &str,
    base: &Style,
    content_w: f32,
) -> Vec<WrappedLine> {
    // One measure-only pass over the whole paragraph (canvas=None => nothing
    // drawn, caret_src=None => markup hidden = the steady-state widths).
    // `byte_to_x[i]` is the canvas x at source byte i; with x0=0 it is the
    // cumulative drawn width up to that byte, so any range's width is a
    // constant-time difference.
    let drawn_x =
        render_inline_with_reveal(None, engine, theme, joined, 0, None, false, base, 0.0, 0.0);
    engine.wrap_optimal_with(joined, base, content_w, |r: std::ops::Range<usize>| {
        drawn_x.get(r.end).copied().unwrap_or(0.0) - drawn_x.get(r.start).copied().unwrap_or(0.0)
    })
}

/// Derive paragraph blocks from the IR instead of re-scanning the body.
///
/// Produces the same `Vec<ParagraphBlock>` as [`scan_paragraphs`] by
/// walking the Doc's `Paragraph` objects and converting their
/// `source_range` into line indices. Unlike the old scanner, this does
/// NOT need `code_status` — the IR already separates paragraphs from
/// code blocks, so there is no ambiguity about which lines are body text.
pub(crate) fn paragraphs_from_doc(doc: &wisp_doc::Doc, body: &str) -> Vec<ParagraphBlock> {
    let line_starts = byte_line_starts(body);
    let mut blocks = Vec::new();
    for &id in doc.children(doc.root()) {
        let obj = doc.get(id);
        if !matches!(obj.kind, wisp_doc::ObjKind::Paragraph) {
            continue;
        }
        let (start, end) = obj.source_range.unwrap_or((0, 0));
        let first_line = byte_to_line(&line_starts, start);
        let last_line = byte_to_line(&line_starts, end.saturating_sub(1)).max(first_line);
        blocks.push(ParagraphBlock {
            first_line,
            last_line_exclusive: last_line + 1,
        });
    }
    blocks
}

/// Pre-scan `body` and group consecutive body lines into paragraphs. Lines
/// inside a fenced code block are skipped (matches the main loop's awareness
/// of code regions). The returned blocks cover only body text; headings,
/// bullets, blanks, code, and images stay in the regular line path.
///
/// **Superseded by [`paragraphs_from_doc`]** (ADR-0009 M2). Kept as a
/// reference implementation; remove once `paragraphs_from_doc` has
/// equivalent tests.
#[allow(dead_code)]
pub(crate) fn scan_paragraphs(body: &str, code_status: &[CodeLineStatus]) -> Vec<ParagraphBlock> {
    let lines: Vec<&str> = body.split('\n').collect();
    let in_code_at = |i: usize| {
        matches!(
            code_status.get(i),
            Some(
                CodeLineStatus::Opening(_)
                    | CodeLineStatus::Content(_)
                    | CodeLineStatus::Closing(_)
            )
        )
    };

    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if is_body_line(lines[i], in_code_at(i)) {
            let start = i;
            while i < lines.len() && is_body_line(lines[i], in_code_at(i)) {
                i += 1;
            }
            blocks.push(ParagraphBlock {
                first_line: start,
                last_line_exclusive: i,
            });
        } else {
            i += 1;
        }
    }
    blocks
}

/// Paint a [`ParagraphBlock`] as one inline flow with per-element source
/// reveal — see the module docs for the rendering model.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_paragraph(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    block: &ParagraphBlock,
    source: &[(usize, &str)],
    _body: &str,
    mut y: f32,
    layout: &Layout,
    page_w: f32,
    caret_lc: Option<(usize, usize)>,
    selection: Option<(usize, usize)>,
    highlights: &[Highlight],
    caret_box: &mut Option<(f32, f32, f32)>,
) -> f32 {
    let body_px = layout.body_px;
    let st = style(body_px, theme.text);
    let lh = layout.lh(engine, &st);
    let text_h = layout.text_h(engine, &st);
    let content_w = (page_w - MARGIN * 2.0).max(0.0);

    let (joined, para_src_lo) = join_paragraph_source(block, source);

    let caret_src = caret_lc.and_then(|(cl, cc)| {
        if block.contains(cl) {
            Some(source[cl].0 + cc)
        } else {
            None
        }
    });
    let reveal_all = layout.source_mode;

    let wrapped = wrap_paragraph(engine, theme, &joined, &st, content_w);
    for wline in &wrapped {
        let slice = &joined[wline.lo..wline.hi];
        let src_lo = para_src_lo + wline.lo;
        let src_hi = para_src_lo + wline.hi;

        // First pass: measure to obtain `byte_to_x` (no drawing). Used for
        // selection / highlight rectangles and the caret position.
        let byte_to_x = render_inline_with_reveal(
            None, engine, theme, slice, src_lo, caret_src, reveal_all, &st, MARGIN, y,
        );
        let line_end_x = *byte_to_x.last().unwrap_or(&MARGIN);

        // Selection (painted under the text).
        if let Some((sel_lo, sel_hi)) = selection {
            if sel_hi > sel_lo && sel_lo < src_hi && sel_hi > src_lo {
                let lo = sel_lo.max(src_lo) - src_lo;
                let hi = sel_hi.min(src_hi) - src_lo;
                let x_lo = byte_to_x.get(lo).copied().unwrap_or(line_end_x);
                let x_hi = byte_to_x.get(hi).copied().unwrap_or(line_end_x);
                if x_hi > x_lo {
                    canvas.fill_rect(x_lo, y, x_hi - x_lo, text_h, theme.selection.to_flux());
                }
            }
        }
        // Highlights layered under the selection.
        for hl in highlights.iter() {
            if hl.hi > hl.lo && hl.lo < src_hi && hl.hi > src_lo {
                let lo = hl.lo.max(src_lo) - src_lo;
                let hi = hl.hi.min(src_hi) - src_lo;
                let x_lo = byte_to_x.get(lo).copied().unwrap_or(line_end_x);
                let x_hi = byte_to_x.get(hi).copied().unwrap_or(line_end_x);
                if x_hi > x_lo {
                    canvas.fill_rect(x_lo, y, x_hi - x_lo, text_h, hl.color);
                }
            }
        }

        // Second pass: draw the text on top of the selection / highlights.
        let _ = render_inline_with_reveal(
            Some(canvas),
            engine,
            theme,
            slice,
            src_lo,
            caret_src,
            reveal_all,
            &st,
            MARGIN,
            y,
        );

        // Caret geometry: byte → x via byte_to_x.
        if let Some(caret_byte) = caret_src {
            if caret_byte >= src_lo && caret_byte <= src_hi {
                let rel = caret_byte - src_lo;
                let caret_x = byte_to_x.get(rel).copied().unwrap_or(line_end_x);
                *caret_box = Some((caret_x, y, text_h));
            }
        }

        y += lh;
    }

    // Paragraph gap: visual spacing between this paragraph and whatever
    // follows (the Typora-style model — blank lines are invisible).
    y += PARA_GAP;

    y
}

/// Hit-test a [`ParagraphBlock`] using the same per-element layout as
/// [`paint_paragraph`]. Returns `Some(byte)` when the click lands inside the
/// paragraph's visual lines, `None` when it falls below (in which case
/// `*line_y` is advanced past the paragraph).
#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_test_paragraph(
    engine: &TextEngine,
    theme: Theme,
    block: &ParagraphBlock,
    source: &[(usize, &str)],
    _body: &str,
    line_y: &mut f32,
    target_y: f32,
    x: f32,
    page_w: f32,
    layout: &Layout,
    caret_lc: Option<(usize, usize)>,
) -> Option<usize> {
    let body_px = layout.body_px;
    let st = style(body_px, theme.text);
    let lh = layout.lh(engine, &st);
    let content_w = (page_w - MARGIN * 2.0).max(0.0);

    let (joined, para_src_lo) = join_paragraph_source(block, source);
    let caret_src = caret_lc.and_then(|(cl, cc)| {
        if block.contains(cl) {
            Some(source[cl].0 + cc)
        } else {
            None
        }
    });
    let reveal_all = layout.source_mode;

    let wrapped = wrap_paragraph(engine, theme, &joined, &st, content_w);
    let mut y = *line_y;
    for wline in &wrapped {
        let next_y = y + lh;
        if target_y < next_y {
            let slice = &joined[wline.lo..wline.hi];
            let src_lo = para_src_lo + wline.lo;
            let byte_to_x = render_inline_with_reveal(
                None, engine, theme, slice, src_lo, caret_src, reveal_all, &st, MARGIN, y,
            );
            // Find the last byte boundary whose canvas x is <= click x.
            let mut byte_idx = 0;
            for (i, &bx) in byte_to_x.iter().enumerate() {
                if bx <= x {
                    byte_idx = i;
                } else {
                    break;
                }
            }
            let max_byte = para_src_lo + joined.len();
            *line_y = next_y;
            return Some((src_lo + byte_idx.min(slice.len())).min(max_byte));
        }
        y = next_y;
    }
    // Include the PARA_GAP in the hit-test range so clicks in the gap map
    // to the paragraph's last byte (not the next block).
    let gap_y = y + PARA_GAP;
    if target_y < gap_y {
        let max_byte = para_src_lo + joined.len().saturating_sub(1);
        *line_y = gap_y;
        return Some(max_byte);
    }
    *line_y = gap_y;
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::block::code::{code_line_status, scan_code_blocks};
    use crate::page::inline::inline_spans_with_src_ranges;

    #[test]
    fn scan_paragraphs_groups_consecutive_body_lines() {
        // No code blocks in this body, so code_status is all None.
        let body = "intro line\nsecond line\n\n- bullet\n- another\n\nafter bullet";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status);
        // Two paragraphs: lines 0-1 ("intro line", "second line") and
        // line 6 ("after bullet"). Trailing blank lines are NOT absorbed
        // — only body lines belong to a paragraph.
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0);
        assert_eq!(paras[0].last_line_exclusive, 2);
        assert_eq!(paras[1].first_line, 6);
        assert_eq!(paras[1].last_line_exclusive, 7);
    }

    #[test]
    fn scan_paragraphs_does_not_absorb_trailing_blanks() {
        // `\n\n` boundaries stay between paragraphs. scan_paragraphs
        // groups only consecutive body lines.
        let body = "abc\n\n\ndef";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0);
        assert_eq!(paras[0].last_line_exclusive, 1); // only "abc"
        assert_eq!(paras[1].first_line, 3);
        assert_eq!(paras[1].last_line_exclusive, 4);
    }

    #[test]
    fn scan_paragraphs_blank_line_breaks_paragraph() {
        // "abc\n\ndef": the blank line breaks the paragraph run. Both
        // paragraphs are single-line. Blank lines are invisible (zero
        // advance) — the gap comes from PARA_GAP in paint_paragraph.
        let body = "abc\n\ndef";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0);
        assert_eq!(paras[0].last_line_exclusive, 1); // only "abc"
        assert_eq!(paras[1].first_line, 2);
        assert_eq!(paras[1].last_line_exclusive, 3);
    }

    #[test]
    fn scan_paragraphs_multiple_blanks_break_paragraph() {
        // "abc\n\n\ndef": multiple blank lines still just break the
        // paragraph — all blanks are invisible regardless of count.
        let body = "abc\n\n\ndef";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0);
        assert_eq!(paras[0].last_line_exclusive, 1); // only "abc"
        assert_eq!(paras[1].first_line, 3);
        assert_eq!(paras[1].last_line_exclusive, 4);
    }

    #[test]
    fn scan_paragraphs_skips_headings_quotes_and_images() {
        let body = "# heading\nbody line\n> quote\n![a](b.png)\nother body";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status);
        // Only "body line" (line 1) and "other body" (line 4) qualify; the
        // heading, quote, and image break the run, so they're two separate
        // single-line paragraphs.
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 1);
        assert_eq!(paras[0].last_line_exclusive, 2);
        assert_eq!(paras[1].first_line, 4);
        assert_eq!(paras[1].last_line_exclusive, 5);
    }

    #[test]
    fn scan_paragraphs_ignores_lines_inside_code_blocks() {
        // Code block on lines 1-3: body-looking lines inside it must not
        // start a paragraph.
        let body = "before\n```\nnot a paragraph\n```\nafter";
        let blocks = scan_code_blocks(body, None);
        let code_status = code_line_status(body, &blocks);
        let paras = scan_paragraphs(body, &code_status);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0); // "before"
        assert_eq!(paras[1].first_line, 4); // "after"
    }

    /// `inline_spans_with_src_ranges` must reconstruct each span's source
    /// byte range — text length plus the leading/trailing markup overhead
    /// implied by the span's flags — so the cursor of the last span closes
    /// back to `line.len()`. This is what makes the per-element reveal
    /// adjacency check correct.
    #[test]
    fn inline_spans_with_src_ranges_covers_full_line() {
        // `**bold**` (8 bytes) + ` plain ` (7 bytes) + `[[link]]` (8 bytes)
        let line = "**bold** plain [[link]]";
        let spans = inline_spans_with_src_ranges(line);
        // The last span's src_hi must equal line.len(), proving the byte
        // range reconstruction is exact.
        let last_hi = spans.last().expect("at least one span").2;
        assert_eq!(last_hi, line.len());

        // Find the bold span: src range must include the `**` markers.
        let bold = spans.iter().find(|(s, _, _)| s.bold).expect("a bold span");
        assert_eq!(bold.1, 0);
        assert_eq!(bold.2, 8); // `**bold**`
        assert_eq!(bold.0.text, "bold");

        // Find the link span: src range must include `[[` and `]]`.
        let link = spans
            .iter()
            .find(|(s, _, _)| s.link.is_some())
            .expect("a link span");
        assert_eq!(link.1, 15);
        assert_eq!(link.2, 23); // `[[link]]`
        assert_eq!(link.0.text, "link");
    }

    #[test]
    fn inline_spans_with_src_ranges_handles_unmatched_markup() {
        // Unmatched `**` collapses into plain text; src range still closes.
        let line = "**unclosed bold";
        let spans = inline_spans_with_src_ranges(line);
        let last_hi = spans.last().expect("at least one span").2;
        assert_eq!(last_hi, line.len());
    }
}
