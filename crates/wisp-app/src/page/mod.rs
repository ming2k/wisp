//! Painting a note page onto a flux canvas — shared by the headless
//! (render-to-PNG) and windowed paths.
//!
//! The painter is line-based so it can place the caret exactly: it tracks each
//! source line's byte offset, styles it by its Markdown role, and — when a
//! line holds the caret — measures the prefix to position the insertion bar.
//! (The structured block model in `wisp_md::doc` is used for export/search;
//! this is the editing layout.)
//!
//! Source-reveal model: block markers (`#`, `-`, `>`, `[ ]`) flip per line —
//! the caret's line (and every line in source mode) shows them raw so they
//! stay editable; other lines render a glyph or bar in their place. Inline
//! markup (`**bold**`, `` `code` ``, `[[wikilink]]`) reveals *per element*,
//! not per line: only the element(s) the caret is adjacent to (source byte
//! ±1) draw their markers, regardless of which line kind holds them. Both
//! rules share one renderer, `inline::render_inline_with_reveal`, so a
//! `**bold**` span behaves the same inside a paragraph, a bullet, a quote,
//! or a heading.
//!
//! Block-level kinds (fenced code, paragraphs, tables) live in [`block`];
//! inline-level styling (bold / code / wikilink, plus per-line classification)
//! lives in [`inline`]; shared types, constants, and helpers live in
//! [`common`]. This module is the dispatcher: it scans the body once for each
//! block kind, then walks source lines and routes each to its painter.

use std::collections::HashMap;

use wisp_render::{flux, style, ImageCache, Rgba, TextEngine, Theme};

mod block;
mod common;
mod inline;

use block::*;
use common::*;
use inline::*;

pub use common::{Highlight, Layout, PageMetrics, Preedit, MARGIN};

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
    doc: &wisp_doc::Doc,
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
    let code_blocks = block::code_blocks_from_doc(doc, body, caret_lc.map(|(l, _)| l));
    let code_status = code_line_status(body, &code_blocks);

    // Pre-scan paragraphs: groups of consecutive body lines. The main loop
    // renders each paragraph as one soft-wrapped inline flow (single `\n`
    // between source lines is a CommonMark soft break — always a space,
    // never a `\n` glyph). Source lines inside a paragraph are skipped by
    // the regular per-line path below. In source mode, paragraphs are not
    // grouped — each source line renders on its own row.
    let paragraphs = block::paragraphs_from_doc(doc, body);
    let mut paras_by_line: HashMap<usize, usize> = HashMap::new();
    for (idx, p) in paragraphs.iter().enumerate() {
        for l in p.first_line..p.last_line_exclusive {
            paras_by_line.insert(l, idx);
        }
    }

    // Collect source lines so the inactive-block painter can index by line.
    let source: Vec<(usize, &str)> = source_lines(body).collect();
    let code_bg_widths = code_block_bg_widths(code_blocks.len(), content_w);
    let code_gutter_w = code_gutter_width(engine, theme, &source, &code_blocks, body_px, layout);
    // Pre-compute which blank lines are invisible (zero vertical advance —
    // the Typora-style model: paragraph gaps come from PARA_GAP, not blank
    // rows).
    let invisible_blanks = invisible_blank_lines(&source, &code_status);

    let mut y = MARGIN - scroll_y;
    // Per-block syntect state. Held outside the loop so consecutive code
    // lines share parse state (multi-line comments, etc.).
    let mut highlighter: Option<crate::syntax::HighlightLines<'static>> = None;
    let mut caret_box: Option<(f32, f32, f32)> = None; // x, y, text height
                                                       // Row stride of the caret's line, for visual-line Up/Down. Defaults to the
                                                       // body line-height, which is exactly the per-visual-line stride a caret
                                                       // inside a soft-wrapped paragraph uses (those lines are painted by
                                                       // `paint_paragraph`, which the main loop skips). The main loop overrides it
                                                       // for a caret that lands on a stand-alone line (blank, heading, bullet,
                                                       // quote, code) whose stride differs.
    let mut caret_advance = layout.lh(engine, &style(body_px, theme.text));

    for (line_idx, &(start, raw)) in source.iter().enumerate() {
        // Table rows are rendered as a block when the loop reaches the
        // block's first line; subsequent rows are skipped here.
        if let Some(&table_idx) = tables_by_line.get(&line_idx) {
            let first_line = tables[table_idx].first_line;
            if line_idx == first_line {
                let block = &tables[table_idx];
                let on_caret_table = caret_lc
                    .map(|(l, _)| l >= block.first_line && l < block.last_line_exclusive)
                    .unwrap_or(false)
                    || layout.source_mode;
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
        // bars tile into a single uninterrupted surface. We gate on the
        // pre-scanned role (`Opening` / `Closing`) rather than the raw text so
        // that a content line which happens to start with ``` (e.g. a nested
        // fence inside a 4-backtick block) renders as code, not as a fence.
        if matches!(cs, CodeLineStatus::Opening(_) | CodeLineStatus::Closing(_)) {
            let st = style(code_px, theme.muted).with_family(MONO);
            let lh = layout.lh(engine, &st);
            match cs {
                CodeLineStatus::Opening(i) => {
                    // Start a fresh highlighter from the opening fence's
                    // language hint and draw a small type label above the
                    // source rows.
                    let lang = code_blocks[i].lang.as_deref().unwrap_or("text");
                    highlighter = Some(crate::syntax::begin(lang, theme.is_dark()));
                    let bg_w = code_bg_widths.get(i).copied().unwrap_or(content_w);
                    canvas.fill_rect(
                        MARGIN,
                        y - LINE_GAP / 2.0,
                        bg_w,
                        lh + LINE_GAP * 0.5,
                        theme.code_bg.to_flux(),
                    );
                    let label_w = engine.measure(lang, &st).width;
                    let label_x = MARGIN + bg_w - CODE_PAD_X - label_w;
                    engine.draw(canvas, label_x.max(MARGIN), y, lang, &st);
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

        if let Some(i) = code_content_idx {
            y = paint_code_content_line(
                canvas,
                engine,
                theme,
                raw,
                start,
                line_idx,
                &code_blocks[i],
                highlighter.as_mut(),
                y,
                layout,
                content_w,
                code_gutter_w,
                selection,
                highlights,
                caret_lc,
                &mut caret_box,
            );
            continue;
        }

        // Paragraph block check: body lines are pre-grouped into paragraphs
        // by `scan_paragraphs`. When the loop reaches a paragraph's first
        // line, paint the entire paragraph in one pass; the paragraph's
        // remaining lines are skipped here. In source mode, skip grouping
        // so each source line renders on its own row.
        if !in_code && !layout.source_mode {
            if let Some(&para_idx) = paras_by_line.get(&line_idx) {
                if line_idx == paragraphs[para_idx].first_line {
                    y = paint_paragraph(
                        canvas,
                        engine,
                        theme,
                        &paragraphs[para_idx],
                        &source,
                        body,
                        y,
                        layout,
                        page_w,
                        caret_lc,
                        selection,
                        highlights,
                        &mut caret_box,
                    );
                }
                continue;
            }
        }

        let on_caret_line = caret_lc.map(|(l, _)| l) == Some(line_idx);

        // Invisible blank line (Typora-style): takes zero vertical space.
        // The paragraph gap is provided by PARA_GAP in the paragraph painter.
        if invisible_blanks.contains(&line_idx) {
            if on_caret_line {
                let default_st = style(body_px, theme.text);
                caret_box = Some((MARGIN, y, layout.text_h(engine, &default_st)));
            }
            continue;
        }

        // `reveal_source` extends the caret-line's "show Markdown source"
        // behaviour to every line when `layout.source_mode` is on. It
        // controls image-syntax reveal and the block-marker prefix (`#`,
        // `-`, `>`, `[ ]`) — which still flips per line. Inline markup
        // (`**bold**`, `` `code` ``, `[[wikilink]]`) is *not* gated by this
        // flag: it reveals per element via `render_inline_with_reveal`,
        // driven by caret adjacency (±1 source byte) plus `source_mode`.
        let reveal_source = on_caret_line || layout.source_mode;

        // A standalone image renders as the picture itself — unless the caret
        // is on its line, where the raw `![alt](src)` shows for editing.
        // Source mode reveals that syntax everywhere.
        if !in_code && !reveal_source {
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

        // `reveal_markers` flips only the *block-level* marker prefix (`#`,
        // `-`, `>`, `[ ]`) of the caret's line (and every line in source
        // mode) to raw text so it is editable. Inline markup inside the body
        // is handled separately by `render_inline_with_reveal`, which reveals
        // per element (±1 source-byte adjacency), not per line.
        let reveal_markers = reveal_source && sl.marker_len > 0;

        if sl.code_bg {
            // Code-block background. Each content line draws a bar tall
            // enough to bridge the line gap below it, so consecutive bars
            // tile into one continuous surface (no seams between lines).
            // Half a gap of padding above and below gives the block a small
            // top/bottom margin while keeping the bars edge-to-edge.
            let bg_w = code_content_idx
                .and_then(|i| code_bg_widths.get(i).copied())
                .unwrap_or(content_w + CODE_PAD_X * 2.0 + code_gutter_w);
            canvas.fill_rect(
                MARGIN - CODE_PAD_X,
                y - LINE_GAP / 2.0,
                bg_w,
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
                let digits_w = (code_gutter_w - CODE_GUTTER_GAP).max(0.0);
                let w = engine.measure(&num, &gstyle).width;
                engine.draw(canvas, MARGIN + digits_w - w, y, &num, &gstyle);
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

        // Compute the unified inline-rendered `byte_to_x` for non-code lines.
        // Every non-code line — heading, bullet, quote, task item, body —
        // renders its inline markup (`**bold**`, `` `code` ``, `[[wikilink]]`)
        // through `render_inline_with_reveal`, so source reveal is consistent
        // everywhere: only the element(s) the caret is adjacent to (source
        // byte ±1) draw their markers, with `source_mode` forcing all markers
        // visible. Block markers (`#`, `-`, `>`, `[ ]`) still flip per line —
        // drawn raw below when `reveal_markers`, as a glyph/bar otherwise
        // (already drawn above).
        //
        // `byte_to_x` covers the marker prefix plus the body, indexed by
        // source-byte offset within the line. Code lines leave this as `None`
        // and keep the existing `paint_line_selection` / `x_for_byte` path.
        let text_h = layout.text_h(engine, &sl.style);
        let mut inline_b2x: Option<Vec<f32>> = None;
        let mut inline_body_x: f32 = x;
        let mut inline_body_caret_src: Option<usize> = None;

        if !in_code && (!sl.display.is_empty() || sl.marker_len > 0) {
            let body_caret_src = caret_lc
                .filter(|(cl, _)| *cl == line_idx)
                .map(|(_, cc)| start + cc);
            // When the block marker is revealed, the body is the raw tail
            // (preserves any trailing whitespace for editing). When it is
            // hidden, the body is the trimmed display text — the trailing
            // whitespace, if any, is shown by the show-invisibles indicator.
            let body_slice: &str = if reveal_markers {
                &raw[sl.marker_len..]
            } else {
                sl.display
            };
            let body_src_lo = start + sl.marker_len;
            let mut b2x = Vec::with_capacity(raw.len() + 1);
            let body_x;
            if reveal_markers {
                // Marker prefix: raw at MARGIN, one byte_to_x entry per byte
                // boundary via the shaper.
                let marker_text = &raw[..sl.marker_len];
                let marker_w = engine.measure(marker_text, &sl.style).width;
                for i in 0..=sl.marker_len {
                    b2x.push(MARGIN + engine.shaper().x_for_byte(marker_text, i, &sl.style));
                }
                body_x = MARGIN + marker_w;
            } else {
                // Marker glyph / bar drawn at MARGIN (above). Marker bytes
                // collapse to the body start — they are not editable while
                // hidden, matching `paint_line_selection`'s saturating map.
                body_x = x;
                for _ in 0..=sl.marker_len {
                    b2x.push(body_x);
                }
            }
            let body_b2x = render_inline_with_reveal(
                None,
                engine,
                theme,
                body_slice,
                body_src_lo,
                body_caret_src,
                layout.source_mode,
                &sl.style,
                body_x,
                y,
            );
            // Append the body's byte_to_x, skipping the first entry — it
            // duplicates the marker end / body start already in `b2x`.
            b2x.extend(body_b2x.iter().skip(1));
            inline_body_x = body_x;
            inline_body_caret_src = body_caret_src;
            inline_b2x = Some(b2x);
        }

        // Find highlights: painted *before* the selection so the selection
        // (and current-match emphasis) sits on top. Non-code lines map via
        // `byte_to_x`; code lines fall back to `paint_line_selection`.
        if !highlights.is_empty() {
            let line_end = start + raw.len();
            if let Some(b2x) = &inline_b2x {
                let line_end_x = *b2x.last().unwrap_or(&MARGIN);
                for hl in highlights
                    .iter()
                    .filter(|h| h.lo < line_end && h.hi > start)
                {
                    let lo = hl.lo.max(start) - start;
                    let hi = hl.hi.min(line_end) - start;
                    let x_lo = b2x.get(lo).copied().unwrap_or(line_end_x);
                    let x_hi = b2x.get(hi).copied().unwrap_or(line_end_x);
                    if x_hi > x_lo {
                        canvas.fill_rect(x_lo, y, x_hi - x_lo, text_h, hl.color);
                    }
                }
            } else {
                let (hl_draw, hl_x, hl_marker_len) = if reveal_markers {
                    (raw, MARGIN, 0)
                } else {
                    (
                        sl.display,
                        if in_code { x + code_gutter_w } else { x },
                        sl.marker_len,
                    )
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
                        text_h,
                        hl_marker_len,
                        hl_draw,
                        &sl.style,
                        hl.color,
                        hl.lo.max(start),
                        hl.hi.min(line_end),
                    );
                }
            }
        }

        // Selection highlight for the part of [sel_lo, sel_hi) on this line.
        // Drawn before the text so glyphs sit on top of the fill.
        if let Some((sel_lo, sel_hi)) = selection {
            let line_end = start + raw.len();
            if sel_lo < line_end && sel_hi > start {
                if let Some(b2x) = &inline_b2x {
                    let lo = sel_lo.max(start) - start;
                    let hi = sel_hi.min(line_end) - start;
                    let line_end_x = *b2x.last().unwrap_or(&MARGIN);
                    let x_lo = b2x.get(lo).copied().unwrap_or(line_end_x);
                    let x_hi = b2x.get(hi).copied().unwrap_or(line_end_x);
                    if x_hi > x_lo {
                        canvas.fill_rect(x_lo, y, x_hi - x_lo, text_h, theme.selection.to_flux());
                    }
                } else {
                    let lo = sel_lo.max(start);
                    let hi = sel_hi.min(line_end);
                    // When markers are revealed (caret line) we draw the raw
                    // text, so the selection must map to raw bytes — no marker
                    // stripping. Otherwise map to the stripped display.
                    let (sel_draw, sel_x, sel_marker_len) = if reveal_markers {
                        (raw, MARGIN, 0)
                    } else {
                        (
                            sl.display,
                            if in_code { x + code_gutter_w } else { x },
                            sl.marker_len,
                        )
                    };
                    paint_line_selection(
                        canvas,
                        engine,
                        raw,
                        start,
                        sel_x,
                        y,
                        text_h,
                        sel_marker_len,
                        sel_draw,
                        &sl.style,
                        theme.selection.to_flux(),
                        lo,
                        hi,
                    );
                }
            }
        }

        // Right edge of the drawn text on this line, when it is a trimmed
        // prose line (used by the show-invisibles indicator). `None` for code
        // and caret lines, where trailing whitespace is not the concern.
        let mut prose_end_x: Option<f32> = None;

        if let Some(b2x) = &inline_b2x {
            // Non-code line: redraw the body via `render_inline_with_reveal`
            // (this time to the canvas). The marker prefix is drawn raw here
            // too when revealed, so the whole line paints in one pass on top
            // of the selection / highlights.
            let body_slice: &str = if reveal_markers {
                &raw[sl.marker_len..]
            } else {
                sl.display
            };
            let body_src_lo = start + sl.marker_len;
            if reveal_markers {
                let marker_text = &raw[..sl.marker_len];
                engine.draw(canvas, MARGIN, y, marker_text, &sl.style);
            }
            let _ = render_inline_with_reveal(
                Some(canvas),
                engine,
                theme,
                body_slice,
                body_src_lo,
                inline_body_caret_src,
                layout.source_mode,
                &sl.style,
                inline_body_x,
                y,
            );
            if !reveal_source {
                prose_end_x = b2x.last().copied();
            }
        } else if !sl.display.is_empty() {
            if in_code && (!on_caret_line || layout.source_mode) && highlighter.is_some() {
                // Highlighted code line: tint each syntect run, falling back
                // to the line style when the run has no colour of its own.
                // The `is_some()` guard above guarantees this is `Some`; the
                // lint is silenced locally because the guard lives in the
                // `else if` condition, not an adjacent `if`.
                #[allow(clippy::unnecessary_unwrap)]
                let h = highlighter.as_mut().unwrap();
                let runs = h.highlight(sl.display);
                let mut pen_x = x + code_gutter_w;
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
                // Caret line on a code block without a highlighter (unknown
                // language, or caret on the opening fence): stripped display.
                let draw_x = if in_code { x + code_gutter_w } else { x };
                engine.draw(canvas, draw_x, y, sl.display, &sl.style);
                if !reveal_source {
                    prose_end_x = Some(draw_x + engine.measure(sl.display, &sl.style).width);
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
                let caret_x = if let Some(b2x) = &inline_b2x {
                    // Non-code line: look up the canvas x for the caret's
                    // source byte directly from `byte_to_x`.
                    let byte_idx = cc.min(raw.len());
                    b2x.get(byte_idx)
                        .copied()
                        .unwrap_or_else(|| *b2x.last().unwrap_or(&MARGIN))
                } else {
                    // Code line: map against raw (when markers revealed) or
                    // the stripped display at the code-text x.
                    let (caret_text, caret_x_base, caret_col) = if reveal_markers {
                        (raw, MARGIN, cc)
                    } else {
                        let disp_col = cc.saturating_sub(sl.marker_len);
                        (
                            sl.display,
                            if in_code { x + code_gutter_w } else { x },
                            disp_col,
                        )
                    };
                    caret_x_base + engine.shaper().x_for_byte(caret_text, caret_col, &sl.style)
                };
                caret_box = Some((caret_x, y, text_h));
            }
        }

        // Vertical advance — see [`line_advance`] for the newline model.
        let adv = line_advance(
            lh,
            cb_idx.is_some(),
            raw.trim().is_empty(),
            sl.marker_len > 0 && sl.indent == 0.0 && is_heading(raw),
        );
        if on_caret_line {
            caret_advance = adv;
        }
        y += adv;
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
        caret_x: caret_box.map(|(cx, _, _)| cx),
        caret_h: caret_box.map(|(_, _, ch)| ch).unwrap_or(0.0),
        caret_advance,
    }
}

/// Map an editor-local click to a source byte offset using the same line
/// layout as [`paint_note`].
#[allow(clippy::too_many_arguments)]
pub fn hit_test_note(
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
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
    let code_blocks = block::code_blocks_from_doc(doc, body, caret_lc.map(|(l, _)| l));
    let code_status = code_line_status(body, &code_blocks);
    let source: Vec<(usize, &str)> = source_lines(body).collect();
    let code_gutter_w = code_gutter_width(engine, theme, &source, &code_blocks, body_px, layout);
    // Pre-compute invisible blank lines — must match `paint_note`'s layout.
    let invisible_blanks = invisible_blank_lines(&source, &code_status);

    // Same paragraph pre-scan as `paint_note`: clicks inside a paragraph
    // must map to the line the user sees (raw source line under the caret,
    // soft-wrapped visual line elsewhere).
    let paragraphs = block::paragraphs_from_doc(doc, body);
    let mut paras_by_line: HashMap<usize, usize> = HashMap::new();
    for (idx, p) in paragraphs.iter().enumerate() {
        for l in p.first_line..p.last_line_exclusive {
            paras_by_line.insert(l, idx);
        }
    }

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
        // Gated on the scanned role so a content line that starts with ```
        // (nested fence) is hit-tested as code, not as a fence line.
        if matches!(cs, CodeLineStatus::Opening(_) | CodeLineStatus::Closing(_)) {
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
        let reveal_source = on_caret_line || layout.source_mode;
        let in_code = matches!(cs, CodeLineStatus::Content(_));

        // Invisible blank line: zero vertical space (must match paint_note).
        // Skip — the click falls through to the adjacent visible line.
        if invisible_blanks.contains(&line_idx) {
            continue;
        }

        if in_code {
            let st = style(code_px, theme.muted).with_family(MONO);
            let lh = layout.lh(engine, &st);
            let text_x = code_text_x(code_gutter_w);
            let text_w = code_text_width(content_w, code_gutter_w);
            let wrapped = engine.wrap(raw, &st, text_w);
            let next_y = line_y + wrapped.len().max(1) as f32 * lh + LINE_GAP;
            if target_y < next_y {
                let mut y = line_y;
                for wline in &wrapped {
                    let visual_next_y = y + lh;
                    if target_y < visual_next_y {
                        let line_text = &raw[wline.lo..wline.hi];
                        return line_hit_plain(
                            engine,
                            line_text,
                            start + wline.lo,
                            x,
                            text_x,
                            0,
                            line_text,
                            &st,
                        );
                    }
                    y = visual_next_y;
                }
                return start + raw.len();
            }
            line_y = next_y;
            continue;
        }

        // Paragraph block check: mirrors paint_note. A click inside a
        // paragraph is resolved against the whole block (raw source line
        // under the caret, soft-wrapped visual line elsewhere). Skip in
        // source mode — mirror `paint_note`.
        if !in_code && !layout.source_mode {
            if let Some(&para_idx) = paras_by_line.get(&line_idx) {
                if line_idx == paragraphs[para_idx].first_line {
                    if let Some(byte) = hit_test_paragraph(
                        engine,
                        theme,
                        &paragraphs[para_idx],
                        &source,
                        body,
                        &mut line_y,
                        target_y,
                        x,
                        page_w,
                        layout,
                        caret_lc,
                    ) {
                        return byte;
                    }
                    // Click was below the paragraph's trailing gap;
                    // `line_y` has been advanced past the paragraph, so
                    // fall through and let the main loop continue.
                }
                continue;
            }
        }

        if !in_code && !reveal_source {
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
        let draw_x = if in_code {
            line_x + code_gutter_w
        } else {
            line_x
        };
        let reveal_markers = reveal_source && sl.marker_len > 0;
        // Vertical advance — shares [`line_advance`] with `paint_note` so the
        // hit-test grid can never drift from the painted layout.
        let adv = line_advance(
            lh,
            cb_idx.is_some(),
            raw.trim().is_empty(),
            sl.marker_len > 0 && sl.indent == 0.0 && is_heading(raw),
        );
        let next_y = line_y + adv;

        if target_y < next_y {
            // Mirror `paint_note`'s two paths. Non-code lines resolve via
            // the unified inline `byte_to_x` (caret adjacency model). Code
            // lines map against raw / display via `line_hit_plain`.
            if !in_code && (!sl.display.is_empty() || sl.marker_len > 0) {
                let body_caret_src = caret_lc
                    .filter(|(cl, _)| *cl == line_idx)
                    .map(|(_, cc)| start + cc);
                let body_slice: &str = if reveal_markers {
                    &raw[sl.marker_len..]
                } else {
                    sl.display
                };
                let body_src_lo = start + sl.marker_len;
                let body_x;
                let mut b2x = Vec::with_capacity(raw.len() + 1);
                if reveal_markers {
                    let marker_text = &raw[..sl.marker_len];
                    let marker_w = engine.measure(marker_text, &sl.style).width;
                    for i in 0..=sl.marker_len {
                        b2x.push(MARGIN + engine.shaper().x_for_byte(marker_text, i, &sl.style));
                    }
                    body_x = MARGIN + marker_w;
                } else {
                    body_x = draw_x;
                    for _ in 0..=sl.marker_len {
                        b2x.push(body_x);
                    }
                }
                let body_b2x = render_inline_with_reveal(
                    None,
                    engine,
                    theme,
                    body_slice,
                    body_src_lo,
                    body_caret_src,
                    layout.source_mode,
                    &sl.style,
                    body_x,
                    0.0,
                );
                b2x.extend(body_b2x.iter().skip(1));
                // Find the last byte boundary whose canvas x is <= click x.
                let mut byte_idx = 0;
                for (i, &bx) in b2x.iter().enumerate() {
                    if bx <= x {
                        byte_idx = i;
                    } else {
                        break;
                    }
                }
                return (start + byte_idx.min(raw.len())).min(line_end);
            }
            // Code line, or a non-code line with nothing to hit (blank line).
            let (draw, draw_x, marker_len) = if reveal_markers {
                (raw, MARGIN, 0)
            } else {
                (sl.display, draw_x, sl.marker_len)
            };
            return line_hit_plain(engine, raw, start, x, draw_x, marker_len, draw, &sl.style);
        }

        line_y = next_y;
        if line_idx == 0 && target_y < MARGIN {
            return 0;
        }
    }

    last_line_end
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
