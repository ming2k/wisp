//! Fenced code blocks: scan + paint + hit-test.
//!
//! A block whose opening fence holds the caret is "uncommitted" and paints as
//! raw source until the caret leaves — so ` ```lang ` only snaps into a
//! rendered code block on Enter. Active blocks draw one continuous background
//! bar across every content line plus the gaps between them, with optional
//! line-number gutter and syntect highlighting.

use wisp_render::{flux, style, Rgba, Style, TextEngine, Theme};

use crate::page::common::{
    paint_line_selection, Highlight, Layout, CODE_GUTTER_GAP, CODE_PAD_X, LINE_GAP, MARGIN, MONO,
};

/// A fenced code block identified during a pre-scan of the body. The main
/// paint loop uses this for two things: (1) drawing one continuous background
/// bar that spans every content line *and* the gaps between them (the old
/// single-pass loop left visible seams between lines); (2) deferring the
/// code-block "look" until the user moves the caret off the opening fence —
/// while the caret sits on ` ```lang ` the block paints as raw source so the
/// fence can be edited without the rendering snapping in mid-keystroke.
pub(crate) struct CodeBlock {
    /// Source-line index of the opening ` ``` ` fence.
    pub(crate) open_line: usize,
    /// One past the last content line. Equals `close_line` when the block is
    /// terminated; otherwise the total line count (unterminated fence).
    pub(crate) content_end: usize,
    /// Source-line index of the closing ` ``` ` fence, if present.
    pub(crate) close_line: Option<usize>,
    /// `false` when the caret is on the opening fence — the block paints as
    /// raw source until the caret leaves.
    pub(crate) active: bool,
    /// Optional info-string language hint from the opening fence, normalised
    /// to its first word.
    pub(crate) lang: Option<String>,
}

impl CodeBlock {
    /// First content-line index (the line after the opening fence).
    pub(crate) fn content_first(&self) -> usize {
        self.open_line + 1
    }

    /// Last source-line index that belongs to this block — the closing fence
    /// when terminated, otherwise the final content line (or the opening
    /// fence itself for an empty unterminated block).
    pub(crate) fn last_line(&self) -> usize {
        self.close_line
            .unwrap_or_else(|| self.content_end.saturating_sub(1))
            .max(self.open_line)
    }
}

/// Per-line role within a code block, looked up by source-line index during
/// the single paint/hit-test pass.
#[derive(Clone, Copy)]
pub(crate) enum CodeLineStatus {
    /// Not part of any code block.
    None,
    /// The opening ` ``` ` fence of block `idx`.
    Opening(usize),
    /// A content line of block `idx`.
    Content(usize),
    /// The closing ` ``` ` fence of block `idx`.
    Closing(usize),
}

/// Derive code blocks from the IR instead of re-scanning the body.
///
/// Produces the same `Vec<CodeBlock>` as [`scan_code_blocks`] by walking
/// the Doc's `Code` objects and converting their `source_range` byte
/// offsets into source-line indices. This is the M2 migration step
/// (ADR-0009): the structural truth comes from `parse_md`, not from a
/// second fence-detection pass over the body string.
pub(crate) fn code_blocks_from_doc(
    doc: &wisp_doc::Doc,
    body: &str,
    caret_line: Option<usize>,
) -> Vec<CodeBlock> {
    let lines: Vec<&str> = body.split('\n').collect();
    let line_starts = byte_line_starts(body);
    let mut blocks = Vec::new();
    for &id in doc.children(doc.root()) {
        let obj = doc.get(id);
        if !matches!(obj.kind, wisp_doc::ObjKind::Code) {
            continue;
        }
        let (start, end) = obj.source_range.unwrap_or((0, 0));
        let open_line = byte_to_line(&line_starts, start);
        let end_line = byte_to_line(&line_starts, end.saturating_sub(1)).max(open_line);
        // Check whether the range's last line is a closing fence (vs an
        // unterminated block that ran to EOF).
        let open_text = lines.get(open_line).copied().unwrap_or("");
        let end_text = lines.get(end_line).copied().unwrap_or("");
        let open_ticks = wisp_md::opening_fence(open_text).unwrap_or(3);
        let close_line = if end_line > open_line && wisp_md::is_closing_fence(end_text, open_ticks)
        {
            Some(end_line)
        } else {
            None
        };
        let content_end = close_line.unwrap_or(lines.len());
        let active = caret_line != Some(open_line);
        let lang = match &obj.data {
            wisp_doc::ObjData::Code { lang, .. } => lang.clone(),
            _ => None,
        };
        blocks.push(CodeBlock {
            open_line,
            content_end,
            close_line,
            active,
            lang,
        });
    }
    blocks
}

/// Byte offsets of the start of each source line in `body` (line 0
/// starts at byte 0). Shared by [`code_blocks_from_doc`] and
/// [`paragraphs_from_doc`] to convert `source_range` byte offsets into
/// line indices.
pub(crate) fn byte_line_starts(body: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, b) in body.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// Line index containing byte `offset`, using a precomputed [`byte_line_starts`]
/// table. Clamped to the last line if `offset` is past the end.
pub(crate) fn byte_to_line(line_starts: &[usize], offset: usize) -> usize {
    match line_starts.binary_search(&offset) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    }
}

/// Scan `body` for fenced code blocks. `caret_line` marks a block inactive
/// when the caret sits on its opening fence, so the renderer can defer the
/// code-block look until the user commits the fence (Enter).
///
/// **Superseded by [`code_blocks_from_doc`]** (ADR-0009 M2): the renderer
/// now derives code blocks from the IR. Kept as a reference implementation
/// and for its test coverage of `CodeBlock` / `CodeLineStatus`; remove once
/// `code_blocks_from_doc` has equivalent tests.
#[allow(dead_code)]
pub(crate) fn scan_code_blocks(body: &str, caret_line: Option<usize>) -> Vec<CodeBlock> {
    let lines: Vec<&str> = body.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(open_ticks) = wisp_md::opening_fence(lines[i]) {
            // A closing fence must have at least as many backticks as the
            // opener and no info string. This matches CommonMark and lets
            // users write nested fences (e.g. 4 backticks around a 3-backtick
            // block) without the inner ``` prematurely closing the outer.
            let mut j = i + 1;
            while j < lines.len() && !wisp_md::is_closing_fence(lines[j], open_ticks) {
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
                lang: fence_lang(lines[i]),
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

/// First word of a fenced-code info string, if any.
#[allow(dead_code)]
fn fence_lang(line: &str) -> Option<String> {
    let rest = line.trim_start();
    let ticks = rest.bytes().take_while(|&b| b == b'`').count();
    if ticks < 3 {
        return None;
    }
    rest[ticks..]
        .split_whitespace()
        .next()
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

/// Build a per-source-line lookup of code-block roles from a scan.
pub(crate) fn code_line_status(body: &str, blocks: &[CodeBlock]) -> Vec<CodeLineStatus> {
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

pub(crate) fn code_block_bg_widths(block_count: usize, content_w: f32) -> Vec<f32> {
    vec![content_w; block_count]
}

pub(crate) fn code_gutter_width(
    engine: &TextEngine,
    theme: Theme,
    source: &[(usize, &str)],
    blocks: &[CodeBlock],
    body_px: f32,
    layout: &Layout,
) -> f32 {
    if !layout.code_line_numbers {
        return 0.0;
    }
    let st = style((body_px - 2.0).max(8.0), theme.muted).with_family(MONO);
    let max_digits = blocks
        .iter()
        .map(|cb| {
            cb.content_end
                .saturating_sub(cb.content_first())
                .min(source.len())
                .max(1)
        })
        .map(|n| n.to_string().len())
        .max()
        .unwrap_or(1);
    let digits_w = engine.measure(&"9".repeat(max_digits), &st).width;
    digits_w + CODE_GUTTER_GAP
}

pub(crate) fn code_text_x(gutter_w: f32) -> f32 {
    MARGIN + CODE_PAD_X + gutter_w
}

pub(crate) fn code_number_right_x(gutter_w: f32) -> f32 {
    MARGIN + CODE_PAD_X + (gutter_w - CODE_GUTTER_GAP).max(0.0)
}

pub(crate) fn code_text_width(content_w: f32, gutter_w: f32) -> f32 {
    (content_w - CODE_PAD_X * 2.0 - gutter_w).max(24.0)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_code_content_line(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    raw: &str,
    start: usize,
    line_idx: usize,
    block: &CodeBlock,
    mut highlighter: Option<&mut crate::syntax::HighlightLines<'static>>,
    mut y: f32,
    layout: &Layout,
    content_w: f32,
    gutter_w: f32,
    selection: Option<(usize, usize)>,
    highlights: &[Highlight],
    caret_lc: Option<(usize, usize)>,
    caret_box: &mut Option<(f32, f32, f32)>,
) -> f32 {
    let code_px = (layout.body_px - 2.0).max(8.0);
    let st = style(code_px, theme.muted).with_family(MONO);
    let lh = layout.lh(engine, &st);
    let text_h = layout.text_h(engine, &st);
    let text_x = code_text_x(gutter_w);
    let text_w = code_text_width(content_w, gutter_w);
    let wrapped = engine.wrap(raw, &st, text_w);
    let visual_lines = wrapped.len().max(1);
    let block_h = visual_lines as f32 * lh + LINE_GAP;

    canvas.fill_rect(
        MARGIN,
        y - LINE_GAP / 2.0,
        content_w,
        block_h,
        theme.code_bg.to_flux(),
    );

    if layout.code_line_numbers {
        let ordinal = (line_idx - block.content_first() + 1) as u32;
        let num = ordinal.to_string();
        let w = engine.measure(&num, &st).width;
        engine.draw(canvas, code_number_right_x(gutter_w) - w, y, &num, &st);
    }

    let runs = highlighter.as_mut().map(|h| h.highlight(raw));
    for (visual_idx, wline) in wrapped.iter().enumerate() {
        let line_y = y + visual_idx as f32 * lh;
        let line_text = &raw[wline.lo..wline.hi];
        let line_start = start + wline.lo;
        let line_end = start + wline.hi;

        for hl in highlights
            .iter()
            .filter(|h| h.lo < line_end && h.hi > line_start)
        {
            paint_line_selection(
                canvas,
                engine,
                line_text,
                line_start,
                text_x,
                line_y,
                text_h,
                0,
                line_text,
                &st,
                hl.color,
                hl.lo.max(line_start),
                hl.hi.min(line_end),
            );
        }

        if let Some((sel_lo, sel_hi)) = selection {
            if sel_lo < line_end && sel_hi > line_start {
                paint_line_selection(
                    canvas,
                    engine,
                    line_text,
                    line_start,
                    text_x,
                    line_y,
                    text_h,
                    0,
                    line_text,
                    &st,
                    theme.selection.to_flux(),
                    sel_lo.max(line_start),
                    sel_hi.min(line_end),
                );
            }
        }

        if let Some(runs) = runs.as_deref() {
            draw_highlighted_code_slice(
                canvas, engine, text_x, line_y, raw, wline.lo, wline.hi, &st, runs,
            );
        } else if !line_text.is_empty() {
            engine.draw(canvas, text_x, line_y, line_text, &st);
        }

        if let Some((cl, cc)) = caret_lc {
            if cl == line_idx {
                let is_last = visual_idx + 1 == wrapped.len();
                let contains = (cc >= wline.lo && cc <= wline.hi) || (is_last && cc >= wline.hi);
                if contains {
                    let local = cc.clamp(wline.lo, wline.hi) - wline.lo;
                    let offset = engine.shaper().x_for_byte(line_text, local, &st);
                    *caret_box = Some((text_x + offset, line_y, text_h));
                }
            }
        }
    }

    y += block_h;
    y
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_highlighted_code_slice(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    x0: f32,
    y: f32,
    raw: &str,
    line_lo: usize,
    line_hi: usize,
    base: &Style,
    runs: &[crate::syntax::Run],
) -> f32 {
    let mut x = x0;
    let mut run_lo = 0usize;
    for run in runs {
        let run_hi = run_lo + run.text.len();
        let seg_lo = run_lo.max(line_lo);
        let seg_hi = run_hi.min(line_hi);
        if seg_hi > seg_lo {
            let mut st = *base;
            if let Some(rgb) = run.color {
                st.color = Rgba::rgb(
                    ((rgb >> 16) & 0xFF) as u8,
                    ((rgb >> 8) & 0xFF) as u8,
                    (rgb & 0xFF) as u8,
                )
                .to_flux();
            }
            if run.bold {
                st.weight = 700.0;
            }
            if run.italic {
                st.italic = true;
            }
            let seg = &raw[seg_lo..seg_hi];
            engine.draw(canvas, x, y, seg, &st);
            x += engine.measure(seg, &st).width;
        }
        run_lo = run_hi;
        if run_lo >= line_hi {
            break;
        }
    }
    x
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
pub(crate) fn paint_code_block_raw(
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

/// Hit-test an inactive code block (caret on its opening fence). Mirrors
/// [`paint_code_block_raw`]: every line renders as raw source with the body
/// style, so the click maps directly against each line's raw bytes at the
/// page margin. The vertical advance must match the painter exactly or
/// clicks would drift off the line the user sees.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_test_code_block_raw(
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
            return crate::page::inline::line_hit_plain(engine, raw, start, x, MARGIN, 0, raw, &st);
        }
        line_y = next_y;
    }
    // Past the block's last line: end of that line.
    let (start, raw) = source.get(last).copied().unwrap_or((0, ""));
    start + raw.len()
}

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
    fn scan_code_blocks_keeps_language_hint() {
        let blocks = scan_code_blocks("```shell\nsudo true\n```", None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].lang.as_deref(), Some("shell"));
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
    fn last_line_handles_unterminated_block() {
        // Unterminated block: last_line falls back to the final content line.
        let blocks = scan_code_blocks("```\na\nb", None);
        assert_eq!(blocks[0].last_line(), 2);
    }

    #[test]
    fn nested_fences_keep_inner_backticks_as_content() {
        // A 4-backtick outer fence must not be closed by an inner 3-backtick
        // line. The inner ``` is content; the outer closes at the second
        // 4-backtick line.
        let body = "````\n```\n````";
        let blocks = scan_code_blocks(body, None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].open_line, 0);
        assert_eq!(blocks[0].close_line, Some(2));
        assert_eq!(blocks[0].content_end, 2); // the inner ``` is content
    }

    #[test]
    fn fence_line_with_info_string_is_not_a_closer() {
        // "```rust" inside a code block has an info string, so it is content.
        let body = "```\n```rust\n```";
        let blocks = scan_code_blocks(body, None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].open_line, 0);
        assert_eq!(blocks[0].close_line, Some(2));
        assert_eq!(blocks[0].content_end, 2);
    }
}
