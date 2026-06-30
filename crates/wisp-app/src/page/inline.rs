//! Inline-level rendering: classify a source line by its Markdown role and
//! draw it with inline markup (`**bold**`, `` `code` ``, `[[wikilink]]`)
//! hidden by default, plus the click X → byte helpers for both literal-source
//! and inline-rendered lines.
//!
//! The unified inline-reveal renderer ([`render_inline_with_reveal`]) is the
//! single source of truth for how inline markup is shown across every
//! non-code line kind (paragraph body, heading, bullet, blockquote, task
//! item). Block-level markers (`#`, `-`, `>`, `[ ]`) still reveal per-line
//! (handled by the callers); inline markup reveals per element — only the
//! element(s) the caret is adjacent to (source byte ±1) draw their `**`,
//! `` ` ``, `[[`/`]]` markers verbatim. Source mode ([`Layout::source_mode`])
//! forces every element adjacent so the whole document renders as raw
//! Markdown.
//!
//! The block painters ([`crate::page::block`]) call into [`classify`] when the
//! main loop reaches a stand-alone line (heading / bullet / quote / image /
//! body fallthrough).

use wisp_render::{flux, style, Style, TextEngine, Theme};

use crate::page::common::{Styled, BULLET_INDENT, MONO, NEST_INDENT, QUOTE_INSET};

/// Whether `raw` would classify as a plain body line (the fallthrough case
/// of [`classify`]: not code, not blank, not a heading, not a bullet, not a
/// blockquote, not a standalone image, not a code fence). Used by
/// [`scan_paragraphs`] to group runs of body lines without re-running the
/// full styling classification.
///
/// [`scan_paragraphs`:`crate::page::block::paragraph::scan_paragraphs`]
pub(crate) fn is_body_line(raw: &str, in_code: bool) -> bool {
    if in_code {
        return false;
    }
    if raw.trim_start().starts_with("```") {
        return false;
    }
    let t = raw.trim_end();
    if t.trim().is_empty() {
        return false;
    }
    if t == ">" || t.strip_prefix("> ").is_some() {
        return false;
    }
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
        return false;
    }
    let trimmed = t.trim_start();
    if trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .is_some()
    {
        return false;
    }
    if parse_image_line(raw).is_some() {
        return false;
    }
    true
}

pub(crate) fn classify<'a>(raw: &'a str, in_code: bool, theme: Theme, body_px: f32) -> Styled<'a> {
    if in_code {
        return Styled {
            display: raw,
            marker_len: 0,
            indent: 0.0,
            style: style((body_px - 2.0).max(8.0), theme.muted).with_family(MONO),
            code_bg: true,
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
        quote: false,
        checkbox: None,
        bullet: false,
    }
}

/// Draw a faint `·` under each trailing whitespace character, starting at
/// `start_x`. Used by the show-invisibles setting on prose lines (whose
/// displayed text is already right-trimmed, so `start_x` is the right edge of
/// the last visible glyph).
pub(crate) fn draw_trailing_ws(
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
pub(crate) fn parse_image_line(raw: &str) -> Option<(&str, &str)> {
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

pub(crate) fn is_heading(raw: &str) -> bool {
    let t = raw.trim_end();
    let h = t.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&h) && t.as_bytes().get(h) == Some(&b' ')
}

/// Map an editor-local click X to a source byte offset on one line that was
/// painted as literal source/display text.
#[allow(clippy::too_many_arguments)]
pub(crate) fn line_hit_plain(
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

/// Walk a slice of inline-rendered text. When `canvas` is `Some`, draw each
/// inline element to it; in all cases, return `byte_to_x` — a vec indexed by
/// **source-byte offset within the slice** giving the canvas x at which that
/// byte starts. `byte_to_x[0] == x0` and `byte_to_x[slice.len()]` is the x
/// just past the last byte. Values are in canvas coordinates (starting at
/// `x0`), so callers can use them directly for selection rectangles, the
/// caret position, and click hit-testing.
///
/// This is the single shared renderer for inline markup across every
/// non-code line kind (paragraph slices, heading/bullet/quote/task bodies).
///
/// Per-element reveal:
/// - `**bold**` / `` `code` `` / `[[wikilink]]`: when the caret is adjacent
///   (source byte within ±1 of the markup's `[abs_lo, abs_hi]` range) OR
///   `reveal_all` is true (source mode), the markers draw verbatim in `base`
///   and the text draws in `base` too; otherwise the markers are skipped and
///   the text draws with its inline style applied (bold weight, code muted,
///   link accent).
/// - `\x01` placeholder (a source `\n` folded into a paragraph's inline
///   flow — single `\n` is a CommonMark soft break): always renders as a
///   space. The `\n` is implicit (Typora-style), never shown as a glyph.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_inline_with_reveal(
    canvas: Option<&flux::Canvas>,
    engine: &TextEngine,
    theme: Theme,
    slice: &str,
    src_lo: usize,
    caret_src: Option<usize>,
    reveal_all: bool,
    base: &Style,
    x0: f32,
    y: f32,
) -> Vec<f32> {
    // One entry per byte boundary. The first entry (for byte 0) is added by
    // the first span's leading/text loop; we do NOT pre-push an extra entry
    // here, because that would shift every `byte_to_x[N]` to mean byte N-1
    // (an off-by-one that misaligns the caret, click mapping, and adjacency
    // trigger).
    //
    // Per-byte resolution: every drawn text run — plain spans, the text inside
    // a `**bold**`/`` `code` ``/`[[link]]` element, and revealed markers — is
    // walked char-by-char so each char's start x is recorded (multi-byte
    // continuation bytes share their char's x). This is what lets the caret and
    // click mapping resolve *inside* an inline element rather than treating it
    // as one indivisible glyph. Drawing char-by-char (rather than one shaped
    // run) trades a little cross-char kerning for byte_to_x that matches the
    // painted glyphs exactly — the same trade the soft-break path already made.
    let mut byte_to_x = Vec::with_capacity(slice.len() + 1);
    let mut pen_x = x0;

    // Draw a plain text segment at the pen in `st`, recording a per-byte x
    // entry for every byte — each char's bytes share that char's start x — so
    // the caret and click mapping resolve *within* a run, not just at its ends.
    // Char-by-char measure+draw keeps `byte_to_x` exactly aligned with the
    // painted glyphs (the same approach the soft-break path below uses). Passed
    // `byte_to_x`/`pen_x` as args so the closure can be reused alongside the
    // direct pushes the hidden-marker and soft-break paths still need.
    let emit = |seg: &str, st: &Style, byte_to_x: &mut Vec<f32>, pen_x: &mut f32| {
        for (cb, ch) in seg.char_indices() {
            let ch_str = &seg[cb..cb + ch.len_utf8()];
            for _ in 0..ch.len_utf8() {
                byte_to_x.push(*pen_x);
            }
            if let Some(c) = canvas {
                engine.draw(c, *pen_x, y, ch_str, st);
            }
            *pen_x += engine.measure(ch_str, st).width;
        }
    };

    for (span, span_lo, span_hi) in inline_spans_with_src_ranges(slice) {
        let abs_lo = src_lo + span_lo;
        let abs_hi = src_lo + span_hi;
        let adjacent = reveal_all
            || caret_src.is_some_and(|c| c >= abs_lo.saturating_sub(1) && c <= abs_hi + 1);

        if span.bold || span.italic || span.strike || span.code || span.link.is_some() {
            // Markup element. Leading + trailing markers, text in between.
            let (leading, trailing): (&str, &str) = if span.bold {
                ("**", "**")
            } else if span.strike {
                ("~~", "~~")
            } else if span.italic {
                ("*", "*")
            } else if span.code {
                ("`", "`")
            } else {
                ("[[", "]]")
            };

            // Leading markup bytes. When revealed (adjacent), draw them
            // char-by-char so the caret can sit between markers; when hidden,
            // record the bytes at pen_x without advancing so source-byte
            // indexing stays aligned but the markers take no horizontal space.
            if adjacent {
                emit(leading, base, &mut byte_to_x, &mut pen_x);
            } else {
                for _ in 0..leading.len() {
                    byte_to_x.push(pen_x);
                }
            }

            let text_st = if adjacent {
                *base
            } else {
                let mut s = *base;
                if span.bold {
                    s.weight = 700.0;
                }
                if span.italic {
                    s.italic = true;
                }
                if span.code {
                    s.color = theme.muted.to_flux();
                }
                if span.link.is_some() {
                    s.color = theme.accent.to_flux();
                }
                s
            };
            // Text bytes — per-char x so the caret/click resolve inside the run.
            let start_x = pen_x;
            emit(&span.text, &text_st, &mut byte_to_x, &mut pen_x);

            if span.strike {
                if let Some(c) = canvas {
                    // Strikethrough drawn across the text width roughly in the middle.
                    let width = pen_x - start_x;
                    let strike_y = y + engine.measure(&span.text, &text_st).height * 0.55;
                    c.fill_rect(start_x, strike_y, width, 1.0, text_st.color);
                }
            }

            // Trailing markup bytes (same reveal rule as the leading markers).
            if adjacent {
                emit(trailing, base, &mut byte_to_x, &mut pen_x);
            } else {
                for _ in 0..trailing.len() {
                    byte_to_x.push(pen_x);
                }
            }
        } else if span.text.contains('\x01') {
            // Plain text with `\x01` placeholders for a paragraph's source
            // `\n` (soft break). Always renders as a space — the `\n` is
            // implicit (Typora-style), never shown as a glyph.
            for (char_byte, ch) in span.text.char_indices() {
                let ch_len = ch.len_utf8();
                for _ in 0..ch_len {
                    byte_to_x.push(pen_x);
                }
                let draw = if ch == '\x01' {
                    " "
                } else {
                    &span.text[char_byte..char_byte + ch_len]
                };
                if let Some(c) = canvas {
                    engine.draw(c, pen_x, y, draw, base);
                }
                pen_x += engine.measure(draw, base).width;
            }
        } else {
            // Plain text without `\x01`: draw char-by-char so byte_to_x has
            // per-char resolution (the caret and click mapping must resolve
            // *within* the span, not just at its ends — otherwise a plain run
            // behaves like one indivisible glyph).
            emit(&span.text, base, &mut byte_to_x, &mut pen_x);
        }
    }

    // Entry for the position just past the last byte (= slice.len()). For an
    // empty slice this is also byte 0's entry, so byte_to_x is never empty.
    byte_to_x.push(pen_x);
    byte_to_x
}

/// Like [`wisp_md::inline_spans`] but each span is paired with its
/// `(src_lo, src_hi)` byte range in the input line, **including** the markup
/// bytes (`**`, `` ` ``, `[[`, `]]`) that `inline_spans` strips from `text`.
/// Used by the per-element reveal renderer (paragraph paint path) to decide
/// whether the caret is adjacent to each inline element.
///
/// The byte range is reconstructed by walking the spans in order and
/// accumulating each span's `text.len()` plus the leading/trailing markup
/// overhead implied by its flags (`**...**` = 4, `` `...` `` = 2,
/// `[[...]]` = 4, plain = 0). Unmatched markup stays inline as plain text —
/// `inline_spans` already collapses it into a plain span — so the math still
/// closes back to `line.len()`.
pub(crate) fn inline_spans_with_src_ranges(line: &str) -> Vec<(wisp_md::Span, usize, usize)> {
    let mut result = Vec::new();
    let mut src_cursor = 0;
    for span in wisp_md::inline_spans(line) {
        let overhead = if span.bold {
            4 // "**" + "**"
        } else if span.strike {
            4 // "~~" + "~~"
        } else if span.italic {
            2 // "*" + "*"
        } else if span.code {
            2 // "`" + "`"
        } else if span.link.is_some() {
            4 // "[[" + "]]"
        } else {
            0
        };
        let src_lo = src_cursor;
        let src_hi = src_cursor + span.text.len() + overhead;
        result.push((span, src_lo, src_hi));
        src_cursor = src_hi;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::common::BODY_PX;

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
}
