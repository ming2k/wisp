//! Inline-level rendering: classify a source line by its Markdown role and
//! draw it with inline markup (`**bold**`, `` `code` ``, `[[wikilink]]`)
//! hidden, plus the click X → byte helpers for both literal-source and
//! inline-rendered lines.
//!
//! The block painters ([`crate::page::block`]) call into [`classify`] when the
//! main loop reaches a stand-alone line (heading / bullet / quote / image /
//! body fallthrough). When the caret lands on the line, the main loop instead
//! re-renders the raw source verbatim — see `paint_note`.

use wisp_render::{flux, style, Style, TextEngine, Theme};

use crate::page::common::{BULLET_INDENT, MONO, NEST_INDENT, QUOTE_INSET, Styled};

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

pub(crate) fn classify<'a>(
    raw: &'a str,
    in_code: bool,
    theme: Theme,
    body_px: f32,
) -> Styled<'a> {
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
pub(crate) fn draw_inline(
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
pub(crate) fn line_hit_inline(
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
