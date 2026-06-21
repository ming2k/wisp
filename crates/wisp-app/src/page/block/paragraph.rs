//! Paragraph blocks: scan + paint + hit-test.
//!
//! A paragraph is a maximal run of consecutive body lines (no markers, no
//! code, no images, no headings, no bullets). When the caret is **not** in
//! the paragraph, the renderer soft-wraps the joined text into flowing visual
//! lines (single `\n` collapses to a space, CommonMark soft-break). When the
//! caret **is** in the paragraph, source lines are joined with a literal
//! `\n` glyph between them and soft-wrapped as one inline flow — the user
//! sees exactly where every source newline lives without the layout actually
//! breaking row-by-row, and `**bold**` / `` `code` `` markup stays visible
//! verbatim for editing.

use wisp_render::{flux, style, Style, TextEngine, Theme};

use crate::page::block::code::CodeLineStatus;
use crate::page::common::{paint_line_selection, Highlight, Layout, MARGIN};
use crate::page::inline::{draw_inline, is_body_line};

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

/// Pre-scan `body` and group consecutive body lines into paragraphs. Lines
/// inside a fenced code block are skipped (matches the main loop's awareness
/// of code regions). The returned blocks cover only body text; headings,
/// bullets, blanks, code, and images stay in the regular line path.
///
/// Blank lines are never absorbed into a paragraph: a `\n\n` boundary is a
/// paragraph separator, so the blank line stays in the main line path where it
/// renders as one empty full-height row (see the blank-line case in the
/// vertical-advance block of `paint_note`). That empty row is what gives a
/// double newline its visible paragraph gap, distinct from a single `\n`
/// soft-break that this function keeps inside one paragraph.
pub(crate) fn scan_paragraphs(
    body: &str,
    code_status: &[CodeLineStatus],
    _caret_line: Option<usize>,
) -> Vec<ParagraphBlock> {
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

/// Paint a [`ParagraphBlock`].
///
/// Two paths share the same vertical stride (`lh` per visual line) so the
/// caret doesn't jump as the user types at a paragraph boundary:
///
/// - **Caret in this paragraph:** each source line keeps its own visual row,
///   rendered verbatim so raw markup (`**bold**`, `` `code` ``) stays visible
///   for editing. A faint `\n` glyph is drawn at the right edge of each
///   source line so the user can see exactly where the source newline lives.
///   The glyph is decoration only — caret geometry and selection mapping
///   still key off the line text, so the `\n` never shifts a click or a
///   caret position.
///
/// - **Caret elsewhere:** source lines are joined with single spaces and
///   soft-wrapped via [`TextEngine::wrap`] into flowing visual lines,
///   rendered with inline styling (markers hidden). This matches
///   CommonMark soft-break: a single `\n` no longer breaks the visual
///   line, only a blank line (paragraph boundary) does.
///
/// A paragraph adds no trailing padding of its own; the vertical gap that
/// separates it from the next block comes from the blank Markdown line(s)
/// between them, each painted as one empty full-height row by the main loop.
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

    let on_caret_para = caret_lc
        .map(|(l, _)| block.contains(l))
        .unwrap_or(false)
        || layout.source_mode;

    if on_caret_para {
        // Caret / source-mode path. Source lines are joined with a literal
        // `\n` glyph between them and soft-wrapped as one inline flow, then
        // each glyph is revealed per-element: only the glyph(s) the caret is
        // adjacent to (within ±1 source byte) render as the visible `\n`;
        // the rest collapse back to a single space (CommonMark soft-break).
        // Markup (`**bold**`, `` `code` ``, `[[wikilink]]`) stays verbatim
        // for now — per-element markup reveal is a follow-up.
        //
        // Because the revealed `\n` (two chars) is wider than the collapsed
        // space, layout depends on which glyphs are revealed. To keep caret
        // and selection geometry pixel-exact we materialise a `render_str`
        // (the actual on-canvas string for this slice) plus a per-render-byte
        // back-pointer `render_to_src` to the source byte each byte draws.
        let (display, mapping) = join_with_nl_glyph(source, block.first_line, block.last_line_exclusive);
        let nl_st = Style {
            color: theme.muted.to_flux(),
            ..st
        };
        let caret_src = caret_lc.and_then(|(cl, cc)| {
            if block.contains(cl) {
                Some(source[cl].0 + cc)
            } else {
                None
            }
        });

        let wrapped = engine.wrap(&display, &st, content_w);
        for wline in &wrapped {
            let line_text = &display[wline.lo..wline.hi];
            let src_lo = joined_byte_to_source(wline.lo, &mapping);
            let src_hi = joined_byte_to_source(wline.hi, &mapping);

            // Build render_str by walking line_text byte-by-byte. Each `\n`
            // glyph inserted by `join_with_nl_glyph` becomes either `\n`
            // (caret adjacent) or a single space. Every other byte is copied
            // verbatim. `render_to_src` records the source byte each render
            // byte corresponds to, so click / caret mapping can round-trip
            // through the renderer's actual output.
            let mut render_str = String::with_capacity(line_text.len() * 2);
            let mut render_to_src: Vec<usize> = Vec::with_capacity(line_text.len() * 2);
            let mut i = 0;
            while i < line_text.len() {
                if line_text[i..].starts_with("\\n") {
                    let nl_src = joined_byte_to_source(wline.lo + i, &mapping);
                    let adjacent = caret_src.is_some_and(|c| {
                        c >= nl_src.saturating_sub(1) && c <= nl_src + 1
                    });
                    let inserted = if adjacent { "\\n" } else { " " };
                    let start = render_str.len();
                    render_str.push_str(inserted);
                    // Both bytes of the glyph (or the one byte of the space)
                    // map back to the same source byte — the `\n`.
                    for _ in start..render_str.len() {
                        render_to_src.push(nl_src);
                    }
                    i += 2;
                } else {
                    // Copy one UTF-8 character.
                    let ch_len = match line_text.as_bytes()[i] {
                        0x00..=0x7F => 1,
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        _ => 4,
                    };
                    let src_byte = joined_byte_to_source(wline.lo + i, &mapping);
                    let start = render_str.len();
                    render_str.push_str(&line_text[i..i + ch_len]);
                    for _ in start..render_str.len() {
                        render_to_src.push(src_byte);
                    }
                    i += ch_len;
                }
            }
            // Sentinel: one past the last render byte maps past the slice.
            render_to_src.push(src_hi);

            // Selection / highlights: map source bytes to render bytes and
            // paint against render_str so the highlight lines up with the
            // actually drawn glyphs.
            let render_byte_for_src = |s: usize| -> usize {
                render_to_src
                    .iter()
                    .position(|&r| r >= s)
                    .unwrap_or(render_str.len())
            };
            if let Some((sel_lo, sel_hi)) = selection {
                if sel_hi > sel_lo && sel_lo < src_hi && sel_hi > src_lo {
                    let lo = render_byte_for_src(sel_lo.max(src_lo));
                    let hi = render_byte_for_src(sel_hi.min(src_hi)).max(lo);
                    paint_line_selection(
                        canvas,
                        engine,
                        &render_str,
                        0,
                        MARGIN,
                        y,
                        text_h,
                        0,
                        &render_str,
                        &st,
                        theme.selection.to_flux(),
                        lo,
                        hi,
                    );
                }
            }
            for hl in highlights.iter() {
                if hl.hi > hl.lo && hl.lo < src_hi && hl.hi > src_lo {
                    let lo = render_byte_for_src(hl.lo.max(src_lo));
                    let hi = render_byte_for_src(hl.hi.min(src_hi)).max(lo);
                    paint_line_selection(
                        canvas, engine, &render_str, 0, MARGIN, y, text_h, 0, &render_str, &st,
                        hl.color, lo, hi,
                    );
                }
            }

            // Draw render_str: `\n` glyph in muted, everything else in the
            // base style.
            let mut pen_x = MARGIN;
            let mut rs = 0;
            while rs < render_str.len() {
                if render_str[rs..].starts_with("\\n") {
                    engine.draw(canvas, pen_x, y, "\\n", &nl_st);
                    pen_x += engine.measure("\\n", &nl_st).width;
                    rs += 2;
                } else {
                    let next = render_str[rs..]
                        .find("\\n")
                        .map(|p| rs + p)
                        .unwrap_or(render_str.len());
                    let seg = &render_str[rs..next];
                    engine.draw(canvas, pen_x, y, seg, &st);
                    pen_x += engine.measure(seg, &st).width;
                    rs = next;
                }
            }

            // Caret geometry: source byte → render byte → x.
            if let Some(caret_byte) = caret_src {
                if caret_byte >= src_lo && caret_byte <= src_hi {
                    let caret_render = render_byte_for_src(caret_byte);
                    let offset = engine.shaper().x_for_byte(&render_str, caret_render, &st);
                    *caret_box = Some((MARGIN + offset, y, text_h));
                }
            }

            y += lh;
        }
    } else {
        // Soft-wrap path: join body lines with single spaces (collapsing
        // source `\n` to a soft-break space) and wrap to content width.
        let mut joined = String::new();
        for &(_, raw) in source[block.first_line..block.last_line_exclusive].iter() {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(raw);
        }

        let wrapped = engine.wrap(&joined, &st, content_w);
        for wline in &wrapped {
            let text = &joined[wline.lo..wline.hi];

            // Selection / highlights on wrapped paragraphs: deferred. The
            // caret's own paragraph uses the path above, which fully
            // supports selection. A multi-paragraph selection that extends
            // into a wrapped paragraph currently shows no highlight there.
            let _ = selection;
            let _ = highlights;

            // Inline-styled draw — hides `**` / `` ` `` / `[[wikilink]]`
            // markers. A styling span that straddles a wrap boundary won't
            // be styled on either side (inline_spans scans a single line
            // and won't find the closing marker). Rare in practice.
            let _ = draw_inline(canvas, engine, MARGIN, y, text, &st, theme);

            y += lh;
        }
    }

    y
}

/// Hit-test a [`ParagraphBlock`].
///
/// Returns `Some(byte)` when the click lands inside the paragraph's visual
/// lines. Returns `None` when the click is below the paragraph, in which case
/// `*line_y` has been advanced past it so the caller's main loop can keep
/// walking to the next block.
///
/// Mirrors [`paint_paragraph`]'s layout exactly: same vertical stride,
/// same caret vs. wrapped decision, so clicks land on the line the user
/// sees.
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

    let on_caret_para = caret_lc
        .map(|(l, _)| block.contains(l))
        .unwrap_or(false)
        || layout.source_mode;
    if on_caret_para {
        // Mirror of `paint_paragraph`'s caret path. Each wrapped slice is
        // rebuilt into the same `render_str` the painter draws (with `\n`
        // glyphs revealed or collapsed based on caret adjacency), then the
        // click X is resolved against `render_str` and round-tripped through
        // `render_to_src` to land on a source byte.
        let (display, mapping) = join_with_nl_glyph(source, block.first_line, block.last_line_exclusive);
        let caret_src = caret_lc.and_then(|(cl, cc)| {
            if block.contains(cl) {
                Some(source[cl].0 + cc)
            } else {
                None
            }
        });
        let wrapped = engine.wrap(&display, &st, content_w);
        let mut y = *line_y;
        for wline in &wrapped {
            let next_y = y + lh;
            if target_y < next_y {
                let line_text = &display[wline.lo..wline.hi];
                let src_lo = joined_byte_to_source(wline.lo, &mapping);

                // Rebuild render_str + render_to_src exactly as paint does.
                let mut render_str = String::with_capacity(line_text.len() * 2);
                let mut render_to_src: Vec<usize> = Vec::with_capacity(line_text.len() * 2);
                let mut i = 0;
                while i < line_text.len() {
                    if line_text[i..].starts_with("\\n") {
                        let nl_src = joined_byte_to_source(wline.lo + i, &mapping);
                        let adjacent = caret_src.is_some_and(|c| {
                            c >= nl_src.saturating_sub(1) && c <= nl_src + 1
                        });
                        let inserted = if adjacent { "\\n" } else { " " };
                        let start = render_str.len();
                        render_str.push_str(inserted);
                        for _ in start..render_str.len() {
                            render_to_src.push(nl_src);
                        }
                        i += 2;
                    } else {
                        let ch_len = match line_text.as_bytes()[i] {
                            0x00..=0x7F => 1,
                            0xC0..=0xDF => 2,
                            0xE0..=0xEF => 3,
                            _ => 4,
                        };
                        let src_byte = joined_byte_to_source(wline.lo + i, &mapping);
                        let start = render_str.len();
                        render_str.push_str(&line_text[i..i + ch_len]);
                        for _ in start..render_str.len() {
                            render_to_src.push(src_byte);
                        }
                        i += ch_len;
                    }
                }

                let local_x = (x - MARGIN).max(0.0);
                let render_byte = engine.shaper().byte_for_x(&render_str, local_x, &st);
                let src_byte = render_to_src
                    .get(render_byte)
                    .copied()
                    .unwrap_or(src_lo + line_text.len());
                *line_y = next_y;
                return Some(src_byte);
            }
            y = next_y;
        }
        *line_y = y;
        return None;
    }

    // Soft-wrap path.
    let mut joined = String::new();
    let mut src_mapping: Vec<(usize, usize, usize)> = Vec::new();
    for &(start, raw) in source[block.first_line..block.last_line_exclusive].iter() {
        if !joined.is_empty() {
            joined.push(' ');
        }
        let joined_start = joined.len();
        joined.push_str(raw);
        src_mapping.push((joined_start, start, raw.len()));
    }

    let wrapped = engine.wrap(&joined, &st, content_w);
    let mut y = *line_y;
    for wline in &wrapped {
        let next_y = y + lh;
        if target_y < next_y {
            let local = &joined[wline.lo..wline.hi];
            let local_x = (x - MARGIN).max(0.0);
            let byte_in_joined = wline.lo + engine.shaper().byte_for_x(local, local_x, &st);
            *line_y = next_y;
            return Some(joined_byte_to_source(byte_in_joined, &src_mapping));
        }
        y = next_y;
    }
    *line_y = y;
    None
}

/// Map a byte offset in the joined-text representation back to a source
/// byte offset. `mapping` is the per-source-line `(joined_start, source_start,
/// raw_len)` triple produced by [`hit_test_paragraph`] or
/// [`join_with_nl_glyph`].
///
/// Bytes in the single-space separators (soft-wrap path) or the literal `\n`
/// glyph (hover path) between source lines map to the end of the preceding
/// source line (so clicking on the separator lands the caret at the line
/// end, where it's most natural to insert).
pub(crate) fn joined_byte_to_source(joined_byte: usize, mapping: &[(usize, usize, usize)]) -> usize {
    // Find the last source line whose joined_start <= joined_byte.
    let mut idx = 0;
    for (i, &(jstart, _, _)) in mapping.iter().enumerate() {
        if jstart <= joined_byte {
            idx = i;
        } else {
            break;
        }
    }
    let (jstart, src_start, raw_len) = mapping[idx];
    let offset_in_line = joined_byte.saturating_sub(jstart).min(raw_len);
    src_start + offset_in_line
}

/// Join the source lines of a paragraph into a single display string with a
/// literal `\n` glyph (two chars: `\` + `n`) between consecutive lines,
/// returning the joined string plus the per-line `(display_start, source_start,
/// raw_len)` mapping that [`joined_byte_to_source`] consumes.
///
/// Used by the caret-in-paragraph paint / hit-test path so the user can see
/// where every source newline lives without the layout actually breaking
/// row-by-row. Source bytes and display bytes do **not** match 1:1 — each
/// source `\n` (one byte) expands into the two-char glyph — so callers must
/// round-trip through the mapping helpers.
fn join_with_nl_glyph(
    source: &[(usize, &str)],
    first_line: usize,
    last_line_exclusive: usize,
) -> (String, Vec<(usize, usize, usize)>) {
    let mut display = String::new();
    let mut mapping = Vec::new();
    for &(start, raw) in source[first_line..last_line_exclusive].iter() {
        if !display.is_empty() {
            display.push_str("\\n");
        }
        let display_start = display.len();
        display.push_str(raw);
        mapping.push((display_start, start, raw.len()));
    }
    (display, mapping)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::block::code::{code_line_status, scan_code_blocks};

    #[test]
    fn scan_paragraphs_groups_consecutive_body_lines() {
        // No code blocks in this body, so code_status is all None.
        let body = "intro line\nsecond line\n\n- bullet\n- another\n\nafter bullet";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status, None);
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
        let paras = scan_paragraphs(body, &code_status, None);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0);
        assert_eq!(paras[0].last_line_exclusive, 1); // only "abc"
        assert_eq!(paras[1].first_line, 3);
        assert_eq!(paras[1].last_line_exclusive, 4);
    }

    #[test]
    fn scan_paragraphs_does_not_absorb_caret_blank_after_paragraph() {
        // "abc\n\ndef": the blank line remains outside both paragraphs even
        // when the caret rests on it — it renders as its own empty row in the
        // main line path, not by collapsing into the previous paragraph.
        let body = "abc\n\ndef";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status, Some(1));
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0);
        assert_eq!(paras[0].last_line_exclusive, 1); // only "abc"
        assert_eq!(paras[1].first_line, 2);
        assert_eq!(paras[1].last_line_exclusive, 3);
    }

    #[test]
    fn scan_paragraphs_does_not_absorb_second_blank() {
        // "abc\n\n\ndef": the caret on the *second* blank (line 2) is a real
        // `\n\n` paragraph break, not a single trailing `\n`, so it is never
        // absorbed — the paragraph stops at "abc".
        let body = "abc\n\n\ndef";
        let code_status = vec![CodeLineStatus::None; body.split('\n').count()];
        let paras = scan_paragraphs(body, &code_status, Some(2));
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
        let paras = scan_paragraphs(body, &code_status, None);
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
        let paras = scan_paragraphs(body, &code_status, None);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].first_line, 0); // "before"
        assert_eq!(paras[1].first_line, 4); // "after"
    }

    #[test]
    fn joined_byte_to_source_maps_within_source_line() {
        // Two source lines join as "alpha beta" (5) + " " (1) + "gamma" (5) = 11 bytes.
        // Source: line 0 = "alpha beta" at bytes 0..10; line 1 = "gamma" at
        // bytes 11..16 (right after the "\n" between them).
        let mapping = [(0, 0, 10), (11, 11, 5)];
        // Click in "alpha" of line 0: joined byte 2 → source byte 2.
        assert_eq!(joined_byte_to_source(2, &mapping), 2);
        // Click in "gamma" of line 1: joined byte 9 (inside "gamma"? wait)
        // — joined[11..16] is "gamma", so joined byte 13 = 'm' (offset 2 in "gamma").
        assert_eq!(joined_byte_to_source(13, &mapping), 13);
        // Click on the joining space (joined byte 10) maps to the end of
        // the preceding source line — the most natural caret spot.
        assert_eq!(joined_byte_to_source(10, &mapping), 10);
        // Past-the-end clamps to the last source line's end.
        assert_eq!(joined_byte_to_source(99, &mapping), 16);
        // Before the first atom clamps to the first source line's start.
        assert_eq!(joined_byte_to_source(0, &mapping), 0);
    }

    #[test]
    fn joined_byte_to_source_handles_three_line_paragraph() {
        // Three source lines: "a" (0..1), "b" (2..3), "c" (4..5).
        // Joined: "a b c" (5 bytes); mapping has 1-byte atoms separated by spaces.
        let mapping = [(0, 0, 1), (2, 2, 1), (4, 4, 1)];
        assert_eq!(joined_byte_to_source(0, &mapping), 0); // 'a'
        assert_eq!(joined_byte_to_source(1, &mapping), 1); // space → end of 'a'
        assert_eq!(joined_byte_to_source(2, &mapping), 2); // 'b'
        assert_eq!(joined_byte_to_source(3, &mapping), 3); // space → end of 'b'
        assert_eq!(joined_byte_to_source(4, &mapping), 4); // 'c'
        assert_eq!(joined_byte_to_source(5, &mapping), 5); // past end
    }

    #[test]
    fn join_with_nl_glyph_roundtrips_through_mapping() {
        // source: "alpha\nbeta\ngamma" — three lines, two source `\n`s.
        let body = "alpha\nbeta\ngamma";
        let source: Vec<(usize, &str)> = vec![(0, "alpha"), (6, "beta"), (11, "gamma")];
        let (display, mapping) = join_with_nl_glyph(&source, 0, 3);
        // Display inserts a two-char `\n` between each pair of source lines.
        assert_eq!(display, "alpha\\nbeta\\ngamma");
        // Display byte 5 (the backslash of the first `\n` glyph) → source
        // byte 5 (the first `\n`).
        assert_eq!(joined_byte_to_source(5, &mapping), 5);
        // Display byte 6 (the 'n' of the first glyph) → same source byte 5
        // (both glyph bytes map back to the one source `\n`).
        assert_eq!(joined_byte_to_source(6, &mapping), 5);
        // Display byte 7 ('b' of beta) → source byte 6.
        assert_eq!(joined_byte_to_source(7, &mapping), 6);
        // Display byte 11 (the backslash of the second `\n` glyph) → source
        // byte 10 (the second `\n`).
        assert_eq!(joined_byte_to_source(11, &mapping), 10);
        let _ = body;
    }
}
