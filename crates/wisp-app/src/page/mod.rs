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

use wisp_render::{flux, style, ImageCache, Rgba, TextEngine, Theme};

#[allow(dead_code, unused_imports)]
mod block;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
mod inline;

use common::*;

pub use common::{Highlight, Layout, PageMetrics, Preedit, MARGIN};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropIndicator {
    pub target: wisp_doc::ObjId,
    pub after: bool,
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
fn char_to_byte(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_idx)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

fn normalize_display_text(s: &str) -> String {
    s.chars().map(|c| if c == '\n' { ' ' } else { c }).collect()
}

#[derive(Clone, Copy)]
struct DrawRun {
    lo: usize,
    hi: usize,
    style: wisp_render::Style,
    code_bg: bool,
}

#[derive(Clone, Copy)]
struct LinearSegment {
    start: usize,
    end: usize,
    id: wisp_doc::ObjId,
}

fn linear_text_for_obj(obj: &wisp_doc::Obj) -> String {
    match &obj.data {
        wisp_doc::ObjData::Heading { .. }
        | wisp_doc::ObjData::Paragraph { .. }
        | wisp_doc::ObjData::Bullet { .. }
        | wisp_doc::ObjData::Blockquote { .. }
        | wisp_doc::ObjData::TaskItem { .. } => obj.text(),
        wisp_doc::ObjData::Code { body, .. } => body.clone(),
        wisp_doc::ObjData::Image { alt, src } => {
            if alt.is_empty() {
                src.clone()
            } else {
                alt.clone()
            }
        }
        wisp_doc::ObjData::Table { header, rows, .. } => {
            let row_text = |row: &[Vec<wisp_doc::Span>]| {
                row.iter()
                    .map(|cell| cell.iter().map(|s| s.text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\t")
            };
            let mut table = row_text(header);
            for row in rows {
                table.push('\n');
                table.push_str(&row_text(row));
            }
            table
        }
        wisp_doc::ObjData::ThematicBreak => "---".to_string(),
        wisp_doc::ObjData::Page { .. } => String::new(),
    }
}

fn linear_segments(doc: &wisp_doc::Doc) -> Vec<LinearSegment> {
    let mut offset = 0usize;
    let mut segments = Vec::new();
    for (i, &id) in doc.children(doc.root()).iter().enumerate() {
        if i > 0 {
            offset += 2; // the "\n\n" separator in Editor::body()
        }
        let obj = doc.get(id);
        let text = linear_text_for_obj(obj);
        let start = offset;
        let end = start + text.len();
        if obj.kind.is_text_bearing() {
            segments.push(LinearSegment { start, end, id });
        }
        offset = end;
    }
    segments
}

fn style_for_marks(
    layout: &Layout,
    theme: Theme,
    obj: &wisp_doc::Obj,
    marks: &wisp_doc::MarkSet,
) -> wisp_render::Style {
    let mut st = style_for_obj(layout, theme, obj);
    for mark in &marks.0 {
        match mark {
            wisp_doc::Mark::Bold => st = st.with_weight(700.0),
            wisp_doc::Mark::Italic => st = st.with_italic(true),
            wisp_doc::Mark::Code => st = style(layout.body_px * 0.92, theme.text).with_family(MONO),
            wisp_doc::Mark::Link { .. } | wisp_doc::Mark::Wikilink { .. } => {
                st.color = theme.accent.to_flux();
            }
            wisp_doc::Mark::Strikethrough => {}
        }
    }
    st
}

fn push_span_runs(
    out: &mut String,
    runs: &mut Vec<DrawRun>,
    layout: &Layout,
    theme: Theme,
    obj: &wisp_doc::Obj,
    spans: &[wisp_doc::Span],
) {
    for span in spans {
        let lo = out.len();
        out.push_str(&normalize_display_text(&span.text));
        let hi = out.len();
        if hi > lo {
            runs.push(DrawRun {
                lo,
                hi,
                style: style_for_marks(layout, theme, obj, &span.marks),
                code_bg: span.marks.is_code(),
            });
        }
    }
}

fn text_and_runs_for_obj(
    layout: &Layout,
    theme: Theme,
    obj: &wisp_doc::Obj,
) -> (String, Vec<DrawRun>) {
    let mut text = String::new();
    let mut runs = Vec::new();
    match &obj.data {
        wisp_doc::ObjData::Heading { spans, .. }
        | wisp_doc::ObjData::Paragraph { spans }
        | wisp_doc::ObjData::Bullet { spans }
        | wisp_doc::ObjData::Blockquote { spans }
        | wisp_doc::ObjData::TaskItem { spans, .. } => {
            push_span_runs(&mut text, &mut runs, layout, theme, obj, spans);
        }
        wisp_doc::ObjData::Code { body, .. } => {
            text.push_str(body);
            runs.push(DrawRun {
                lo: 0,
                hi: text.len(),
                style: style_for_obj(layout, theme, obj),
                code_bg: false,
            });
        }
        wisp_doc::ObjData::Table { header, .. } => {
            text = header
                .iter()
                .map(|cell| cell.iter().map(|s| s.text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("   ");
            runs.push(DrawRun {
                lo: 0,
                hi: text.len(),
                style: style_for_obj(layout, theme, obj),
                code_bg: false,
            });
        }
        wisp_doc::ObjData::Image { alt, src } => {
            text = if alt.is_empty() {
                src.clone()
            } else {
                alt.clone()
            };
            runs.push(DrawRun {
                lo: 0,
                hi: text.len(),
                style: style_for_obj(layout, theme, obj),
                code_bg: false,
            });
        }
        wisp_doc::ObjData::ThematicBreak | wisp_doc::ObjData::Page { .. } => {}
    }
    (text, runs)
}

fn wrapped_ranges(
    engine: &TextEngine,
    text: &str,
    runs: &[DrawRun],
    fallback: &wisp_render::Style,
    content_w: f32,
) -> Vec<std::ops::Range<usize>> {
    if text.is_empty() {
        return vec![0..0];
    }
    let mut ranges = Vec::new();
    let mut start = 0usize;
    loop {
        let rel_end = text[start..].find('\n').unwrap_or(text.len() - start);
        let end = start + rel_end;
        if start == end {
            ranges.push(start..end);
        } else {
            let slice = &text[start..end];
            let wrapped = engine.wrap_optimal_with(slice, fallback, content_w, |r| {
                measure_range(engine, text, runs, (start + r.start)..(start + r.end))
            });
            if wrapped.is_empty() {
                ranges.push(start..end);
            } else {
                ranges.extend(
                    wrapped
                        .iter()
                        .map(|line| (start + line.lo)..(start + line.hi)),
                );
            }
        }
        if end >= text.len() {
            break;
        }
        start = end + 1;
    }
    ranges
}

fn style_for_obj(layout: &Layout, theme: Theme, obj: &wisp_doc::Obj) -> wisp_render::Style {
    let mut st = match obj.kind {
        wisp_doc::ObjKind::Heading => style(layout.body_px * 1.45, theme.text).with_weight(700.0),
        wisp_doc::ObjKind::Code => style(layout.body_px * 0.92, theme.text).with_family(MONO),
        wisp_doc::ObjKind::Blockquote => style(layout.body_px, theme.muted),
        _ => style(layout.body_px, theme.text),
    };
    if matches!(obj.kind, wisp_doc::ObjKind::Code) {
        st = st.with_family(MONO);
    }
    st
}

fn run_style_at(runs: &[DrawRun], byte: usize, fallback: wisp_render::Style) -> wisp_render::Style {
    runs.iter()
        .find(|run| byte >= run.lo && byte < run.hi)
        .map(|run| run.style)
        .unwrap_or(fallback)
}

fn measure_range(
    engine: &TextEngine,
    text: &str,
    runs: &[DrawRun],
    range: std::ops::Range<usize>,
) -> f32 {
    if range.start >= range.end {
        return 0.0;
    }
    let mut width = 0.0;
    for run in runs {
        let lo = run.lo.max(range.start);
        let hi = run.hi.min(range.end);
        if lo < hi {
            width += engine.measure(&text[lo..hi], &run.style).width;
        }
    }
    width
}

fn byte_for_x_in_range(
    engine: &TextEngine,
    text: &str,
    runs: &[DrawRun],
    range: std::ops::Range<usize>,
    target_x: f32,
) -> usize {
    let mut best = range.start;
    for (byte, _) in text[range.clone()].char_indices() {
        let b = range.start + byte;
        let x = measure_range(engine, text, runs, range.start..b);
        if x <= target_x {
            best = b;
        } else {
            break;
        }
    }
    let end_x = measure_range(engine, text, runs, range.start..range.end);
    if target_x >= end_x {
        range.end
    } else {
        best
    }
}

fn draw_text_range(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    text: &str,
    runs: &[DrawRun],
    range: std::ops::Range<usize>,
    mut x: f32,
    y: f32,
    text_h: f32,
) {
    for run in runs {
        let lo = run.lo.max(range.start);
        let hi = run.hi.min(range.end);
        if lo >= hi {
            continue;
        }
        let slice = &text[lo..hi];
        let w = engine.measure(slice, &run.style).width;
        if run.code_bg {
            canvas.fill_rect(
                x - 2.0,
                y - 1.0,
                w + 4.0,
                text_h + 2.0,
                theme.code_bg.to_flux(),
            );
        }
        engine.draw(canvas, x, y, slice, &run.style);
        x += w;
    }
}

fn selection_offsets_for_obj(
    doc: &wisp_doc::Doc,
    obj: &wisp_doc::Obj,
    selection: Option<wisp_doc::edit::ObjRange>,
) -> Option<(usize, usize)> {
    let range = selection?;
    if range.from.obj == obj.id && range.to.obj == obj.id {
        return Some((range.from.offset, range.to.offset));
    }
    let children = doc.children(doc.root());
    let obj_i = children.iter().position(|&id| id == obj.id)?;
    let from_i = children.iter().position(|&id| id == range.from.obj)?;
    let to_i = children.iter().position(|&id| id == range.to.obj)?;
    if obj_i < from_i || obj_i > to_i {
        return None;
    }
    let len = obj.text_len();
    if obj_i == from_i {
        Some((range.from.offset, len))
    } else if obj_i == to_i {
        Some((0, range.to.offset))
    } else if obj.kind.is_text_bearing() {
        Some((0, len))
    } else {
        None
    }
}

fn highlight_offsets_for_obj(
    segments: &[LinearSegment],
    obj: &wisp_doc::Obj,
    highlights: &[Highlight],
) -> Vec<(usize, usize, u32)> {
    let Some(segment) = segments.iter().find(|segment| segment.id == obj.id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for h in highlights {
        let lo = h.lo.max(segment.start);
        let hi = h.hi.min(segment.end);
        if hi > lo {
            out.push((lo - segment.start, hi - segment.start, h.color));
        }
    }
    out
}

fn paint_text_obj(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    obj: &wisp_doc::Obj,
    y: f32,
    layout: &Layout,
    caret: Option<wisp_doc::edit::ObjPos>,
    selection: Option<wisp_doc::edit::ObjRange>,
    highlights: &[(usize, usize, u32)],
    caret_box: &mut Option<(f32, f32, f32)>,
    prefix: &str,
    indent: f32,
    page_w: f32,
) -> f32 {
    let (text, runs) = text_and_runs_for_obj(layout, theme, obj);
    let fallback = style_for_obj(layout, theme, obj);
    let lh = layout.lh(engine, &fallback);
    let text_h = layout.text_h(engine, &fallback);
    let x = MARGIN + indent;
    let pst = style(layout.body_px, theme.muted);
    let prefix_w = if prefix.is_empty() {
        0.0
    } else {
        engine.measure(prefix, &pst).width
    };
    let text_x = x + prefix_w;
    let content_w = (page_w - MARGIN * 2.0 - indent - prefix_w).max(40.0);
    let line_ranges = wrapped_ranges(engine, &text, &runs, &fallback, content_w);

    if matches!(obj.kind, wisp_doc::ObjKind::Code) {
        canvas.fill_rect(
            MARGIN - 10.0,
            y - 4.0,
            720.0,
            lh * line_ranges.len() as f32 + 8.0,
            theme.code_bg.to_flux(),
        );
    }

    let selection_bytes = selection_offsets_for_obj(doc, obj, selection)
        .map(|(lo, hi)| (char_to_byte(&text, lo), char_to_byte(&text, hi)));
    let caret_byte = caret
        .filter(|pos| pos.obj == obj.id)
        .map(|pos| char_to_byte(&text, pos.offset));

    let mut line_y = y;
    for (i, range) in line_ranges.iter().cloned().enumerate() {
        if matches!(obj.kind, wisp_doc::ObjKind::Blockquote) {
            canvas.fill_rect(MARGIN - 14.0, line_y - 2.0, 3.0, lh, theme.muted.to_flux());
        }
        if i == 0 && !prefix.is_empty() {
            engine.draw(canvas, x, line_y, prefix, &pst);
        }

        for &(hl_lo, hl_hi, color) in highlights {
            let lo = hl_lo.max(range.start);
            let hi = hl_hi.min(range.end);
            if hi > lo {
                let x0 = measure_range(engine, &text, &runs, range.start..lo);
                let x1 = measure_range(engine, &text, &runs, range.start..hi);
                canvas.fill_rect(text_x + x0, line_y, (x1 - x0).max(2.0), text_h, color);
            }
        }

        if let Some((sel_lo, sel_hi)) = selection_bytes {
            let lo = sel_lo.max(range.start);
            let hi = sel_hi.min(range.end);
            if hi > lo {
                let x0 = measure_range(engine, &text, &runs, range.start..lo);
                let x1 = measure_range(engine, &text, &runs, range.start..hi);
                canvas.fill_rect(
                    text_x + x0,
                    line_y,
                    (x1 - x0).max(2.0),
                    text_h,
                    theme.selection.to_flux(),
                );
            }
        }

        if range.start < range.end {
            draw_text_range(
                canvas,
                engine,
                theme,
                &text,
                &runs,
                range.clone(),
                text_x,
                line_y,
                text_h,
            );
        }

        if let Some(byte) = caret_byte {
            if byte >= range.start && byte <= range.end {
                let cx = text_x + measure_range(engine, &text, &runs, range.start..byte);
                let caret_style = run_style_at(&runs, byte, fallback);
                let caret_h = layout.text_h(engine, &caret_style);
                *caret_box = Some((cx, line_y, caret_h));
            }
        }
        line_y += lh;
    }

    line_y + PARA_GAP
}

fn hit_test_text_obj(
    engine: &TextEngine,
    theme: Theme,
    obj: &wisp_doc::Obj,
    y: &mut f32,
    target_y: f32,
    x: f32,
    layout: &Layout,
    indent: f32,
    page_w: f32,
) -> Option<wisp_doc::edit::ObjPos> {
    let (text, runs) = text_and_runs_for_obj(layout, theme, obj);
    let fallback = style_for_obj(layout, theme, obj);
    let lh = layout.lh(engine, &fallback);
    let prefix_w = 0.0;
    let content_w = (page_w - MARGIN * 2.0 - indent - prefix_w).max(40.0);
    let line_ranges = wrapped_ranges(engine, &text, &runs, &fallback, content_w);
    let top = *y;
    let bottom = top + lh * line_ranges.len() as f32 + PARA_GAP;
    *y = bottom;
    if target_y < top || target_y > bottom {
        return None;
    }
    let line_idx = ((target_y - top) / lh).floor().max(0.0) as usize;
    let line_idx = line_idx.min(line_ranges.len().saturating_sub(1));
    let range = line_ranges[line_idx].clone();
    let rel_x = (x - MARGIN - indent).max(0.0);
    let byte = byte_for_x_in_range(engine, &text, &runs, range, rel_x).min(text.len());
    let byte = if text.is_char_boundary(byte) {
        byte
    } else {
        let mut b = byte;
        while b > 0 && !text.is_char_boundary(b) {
            b -= 1;
        }
        b
    };
    Some(wisp_doc::edit::ObjPos {
        obj: obj.id,
        offset: text[..byte].chars().count(),
    })
}

fn text_obj_height(
    engine: &TextEngine,
    theme: Theme,
    obj: &wisp_doc::Obj,
    layout: &Layout,
    indent: f32,
    page_w: f32,
) -> f32 {
    let (text, runs) = text_and_runs_for_obj(layout, theme, obj);
    let fallback = style_for_obj(layout, theme, obj);
    let lh = layout.lh(engine, &fallback);
    let content_w = (page_w - MARGIN * 2.0 - indent).max(40.0);
    let line_ranges = wrapped_ranges(engine, &text, &runs, &fallback, content_w);
    lh * line_ranges.len() as f32 + PARA_GAP
}

fn object_height(
    engine: &TextEngine,
    theme: Theme,
    obj: &wisp_doc::Obj,
    images: &ImageCache,
    layout: &Layout,
    page_w: f32,
) -> f32 {
    match obj.kind {
        wisp_doc::ObjKind::Heading | wisp_doc::ObjKind::Paragraph | wisp_doc::ObjKind::Code => {
            text_obj_height(engine, theme, obj, layout, 0.0, page_w)
        }
        wisp_doc::ObjKind::Bullet | wisp_doc::ObjKind::TaskItem => {
            text_obj_height(engine, theme, obj, layout, 16.0, page_w)
        }
        wisp_doc::ObjKind::Blockquote => {
            text_obj_height(engine, theme, obj, layout, QUOTE_INSET, page_w)
        }
        wisp_doc::ObjKind::Table => text_obj_height(engine, theme, obj, layout, 0.0, page_w),
        wisp_doc::ObjKind::Image => {
            if let wisp_doc::ObjData::Image { src, .. } = &obj.data {
                images
                    .get(src)
                    .map(|img| {
                        let w = (img.width as f32).min(720.0);
                        w * img.height as f32 / img.width.max(1) as f32 + PARA_GAP
                    })
                    .unwrap_or_else(|| {
                        let st = style(layout.body_px, theme.muted);
                        layout.lh(engine, &st) + PARA_GAP
                    })
            } else {
                0.0
            }
        }
        wisp_doc::ObjKind::ThematicBreak => 24.0,
        _ => 0.0,
    }
}

/// Map a click in the left page gutter to a whole block. This is separate
/// from text hit-testing: body clicks stay caret-oriented, while the quiet
/// gutter gives the host a block-level affordance for selection/drag handles.
#[allow(clippy::too_many_arguments)]
pub fn hit_test_block_gutter(
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    images: &ImageCache,
    x: f32,
    y: f32,
    page_w: f32,
    scroll_y: f32,
    layout: &Layout,
) -> Option<wisp_doc::ObjId> {
    let gutter_left = (MARGIN - 34.0).max(0.0);
    let gutter_right = MARGIN - 6.0;
    if x < gutter_left || x > gutter_right {
        return None;
    }

    let target_y = y + scroll_y;
    hit_test_block_y(engine, theme, doc, images, target_y, page_w, layout)
}

/// Map an absolute document y coordinate to the block occupying that vertical
/// band. Used by block dragging after the handle has captured the gesture.
pub fn hit_test_block_y(
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    images: &ImageCache,
    target_y: f32,
    page_w: f32,
    layout: &Layout,
) -> Option<wisp_doc::ObjId> {
    let mut block_y = MARGIN;
    for id in doc.children(doc.root()) {
        let obj = doc.get(*id);
        let h = object_height(engine, theme, obj, images, layout, page_w);
        let top = block_y;
        let bottom = block_y + h;
        if target_y >= top && target_y <= bottom {
            return Some(obj.id);
        }
        block_y = bottom;
    }
    None
}

pub fn drop_indicator_at_y(
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    images: &ImageCache,
    target_y: f32,
    page_w: f32,
    layout: &Layout,
) -> Option<DropIndicator> {
    let mut block_y = MARGIN;
    for id in doc.children(doc.root()) {
        let obj = doc.get(*id);
        let h = object_height(engine, theme, obj, images, layout, page_w);
        let top = block_y;
        let bottom = block_y + h;
        if target_y >= top && target_y <= bottom {
            return Some(DropIndicator {
                target: obj.id,
                after: target_y >= top + h * 0.5,
            });
        }
        block_y = bottom;
    }
    doc.children(doc.root())
        .last()
        .map(|&target| DropIndicator {
            target,
            after: true,
        })
}

#[allow(clippy::too_many_arguments)]
pub fn hit_test_task_checkbox(
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    images: &ImageCache,
    x: f32,
    y: f32,
    page_w: f32,
    scroll_y: f32,
    layout: &Layout,
) -> Option<wisp_doc::ObjId> {
    let target_y = y + scroll_y;
    let mut block_y = MARGIN;
    for id in doc.children(doc.root()) {
        let obj = doc.get(*id);
        let h = object_height(engine, theme, obj, images, layout, page_w);
        let top = block_y;
        let bottom = block_y + h;
        if target_y >= top && target_y <= bottom {
            if obj.kind == wisp_doc::ObjKind::TaskItem {
                let st = style(layout.body_px, theme.muted);
                let hit_x0 = MARGIN + 16.0;
                let hit_x1 = hit_x0 + engine.measure("[x]", &st).width + 8.0;
                if x >= hit_x0 && x <= hit_x1 {
                    return Some(obj.id);
                }
            }
            return None;
        }
        block_y = bottom;
    }
    None
}

fn selection_covers_obj(obj: &wisp_doc::Obj, selection: Option<wisp_doc::edit::ObjRange>) -> bool {
    let Some(range) = selection else {
        return false;
    };
    range.from.obj == obj.id
        && range.to.obj == obj.id
        && range.from.offset == 0
        && range.to.offset == obj.text_len()
}

fn paint_block_handle(canvas: &flux::Canvas, theme: Theme, y: f32, active: bool) {
    let color = if active {
        theme.accent.with_alpha(180)
    } else {
        theme.muted.with_alpha(120)
    }
    .to_flux();
    let x = MARGIN - 26.0;
    let dot = 3.0;
    let gap = 4.0;
    for row in 0..3 {
        for col in 0..2 {
            canvas.fill_rect(
                x + col as f32 * (dot + gap),
                y + 4.0 + row as f32 * (dot + gap),
                dot,
                dot,
                color,
            );
        }
    }
}

fn paint_drop_indicator(canvas: &flux::Canvas, theme: Theme, y: f32, page_w: f32) {
    let x = MARGIN - 4.0;
    let w = (page_w - MARGIN * 2.0 + 8.0).max(80.0);
    canvas.fill_rect(x, y - 1.0, w, 2.0, theme.accent.with_alpha(190).to_flux());
}

#[allow(clippy::too_many_arguments)]
pub fn paint_note(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    caret: Option<wisp_doc::edit::ObjPos>,
    selection: Option<wisp_doc::edit::ObjRange>,
    preedit: Option<Preedit<'_>>,
    highlights: &[Highlight],
    images: &ImageCache,
    page_w: f32,
    scroll_y: f32,
    layout: &Layout,
    hovered_block: Option<wisp_doc::ObjId>,
    drop_indicator: Option<DropIndicator>,
    caret_visible: bool,
) -> PageMetrics {
    let mut y = MARGIN - scroll_y;
    let mut caret_box: Option<(f32, f32, f32)> = None;
    let caret_advance = layout.lh(engine, &style(layout.body_px, theme.text));
    let segments = linear_segments(doc);

    for id in doc.children(doc.root()) {
        let obj = doc.get(*id);
        if drop_indicator
            == Some(DropIndicator {
                target: obj.id,
                after: false,
            })
        {
            paint_drop_indicator(canvas, theme, y, page_w);
        }
        let selected_block = selection_covers_obj(obj, selection);
        if hovered_block == Some(obj.id) || selected_block {
            paint_block_handle(canvas, theme, y, selected_block);
        }
        y = match obj.kind {
            wisp_doc::ObjKind::Heading | wisp_doc::ObjKind::Paragraph | wisp_doc::ObjKind::Code => {
                let obj_highlights = highlight_offsets_for_obj(&segments, obj, highlights);
                paint_text_obj(
                    canvas,
                    engine,
                    theme,
                    doc,
                    obj,
                    y,
                    layout,
                    caret,
                    selection,
                    &obj_highlights,
                    &mut caret_box,
                    "",
                    0.0,
                    page_w,
                )
            }
            wisp_doc::ObjKind::Bullet => {
                let obj_highlights = highlight_offsets_for_obj(&segments, obj, highlights);
                paint_text_obj(
                    canvas,
                    engine,
                    theme,
                    doc,
                    obj,
                    y,
                    layout,
                    caret,
                    selection,
                    &obj_highlights,
                    &mut caret_box,
                    "•  ",
                    16.0,
                    page_w,
                )
            }
            wisp_doc::ObjKind::Image => {
                if let wisp_doc::ObjData::Image { alt, src } = &obj.data {
                    if let Some(img) = images.get(src) {
                        let max_w = 720.0;
                        let w = (img.width as f32).min(max_w);
                        let h = w * img.height as f32 / img.width.max(1) as f32;
                        canvas.draw_image(&img.image, MARGIN, y, w, h);
                        y + h + PARA_GAP
                    } else {
                        let label = if alt.is_empty() {
                            src.clone()
                        } else {
                            format!("{alt}  {src}")
                        };
                        let st = style(layout.body_px, theme.muted);
                        engine.draw(canvas, MARGIN, y, &label, &st);
                        y + layout.lh(engine, &st) + PARA_GAP
                    }
                } else {
                    y
                }
            }
            wisp_doc::ObjKind::Blockquote => {
                let obj_highlights = highlight_offsets_for_obj(&segments, obj, highlights);
                paint_text_obj(
                    canvas,
                    engine,
                    theme,
                    doc,
                    obj,
                    y,
                    layout,
                    caret,
                    selection,
                    &obj_highlights,
                    &mut caret_box,
                    "",
                    QUOTE_INSET,
                    page_w,
                )
            }
            wisp_doc::ObjKind::TaskItem => {
                let prefix = match &obj.data {
                    wisp_doc::ObjData::TaskItem { checked, .. } if *checked => "[x]  ",
                    _ => "[ ]  ",
                };
                let obj_highlights = highlight_offsets_for_obj(&segments, obj, highlights);
                paint_text_obj(
                    canvas,
                    engine,
                    theme,
                    doc,
                    obj,
                    y,
                    layout,
                    caret,
                    selection,
                    &obj_highlights,
                    &mut caret_box,
                    prefix,
                    16.0,
                    page_w,
                )
            }
            wisp_doc::ObjKind::ThematicBreak => {
                canvas.fill_rect(MARGIN, y + 8.0, 720.0, 1.0, theme.muted.to_flux());
                y + 24.0
            }
            wisp_doc::ObjKind::Table => {
                let obj_highlights = highlight_offsets_for_obj(&segments, obj, highlights);
                paint_text_obj(
                    canvas,
                    engine,
                    theme,
                    doc,
                    obj,
                    y,
                    layout,
                    caret,
                    selection,
                    &obj_highlights,
                    &mut caret_box,
                    "",
                    0.0,
                    page_w,
                )
            }
            _ => y,
        };
        if drop_indicator
            == Some(DropIndicator {
                target: obj.id,
                after: true,
            })
        {
            paint_drop_indicator(canvas, theme, y, page_w);
        }
    }

    if let Some((cx, cy, ch)) = caret_box {
        let preedit_active = preedit.is_some_and(|p| !p.text.is_empty());
        if !preedit_active && caret_visible {
            let caret = Rgba::hex(0x3B82F6);
            canvas.fill_rect(cx, cy, 2.0, ch, caret.to_flux());
        }
    }

    if let (Some(preedit), Some((cx, cy, _))) = (preedit, caret_box) {
        if !preedit.text.is_empty() {
            let st = style(layout.body_px.max(8.0), theme.text);
            let m = engine.measure(preedit.text, &st);
            let underline_y = cy + m.height - 2.0;
            canvas.fill_rect(cx, underline_y, m.width, 1.0, theme.text.to_flux());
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
    _caret: Option<wisp_doc::edit::ObjPos>,
    images: &ImageCache,
    x: f32,
    y: f32,
    page_w: f32,
    scroll_y: f32,
    layout: &Layout,
) -> wisp_doc::edit::ObjPos {
    let target_y = y + scroll_y;
    let mut line_y = MARGIN;

    for id in doc.children(doc.root()) {
        let obj = doc.get(*id);
        let hit = match obj.kind {
            wisp_doc::ObjKind::Heading | wisp_doc::ObjKind::Paragraph | wisp_doc::ObjKind::Code => {
                hit_test_text_obj(
                    engine,
                    theme,
                    obj,
                    &mut line_y,
                    target_y,
                    x,
                    layout,
                    0.0,
                    page_w,
                )
            }
            wisp_doc::ObjKind::Bullet => hit_test_text_obj(
                engine,
                theme,
                obj,
                &mut line_y,
                target_y,
                x,
                layout,
                16.0,
                page_w,
            ),
            wisp_doc::ObjKind::Image => {
                if let wisp_doc::ObjData::Image { src, .. } = &obj.data {
                    let h = images
                        .get(src)
                        .map(|img| {
                            let w = (img.width as f32).min(720.0);
                            w * img.height as f32 / img.width.max(1) as f32 + PARA_GAP
                        })
                        .unwrap_or_else(|| {
                            let st = style(layout.body_px, theme.muted);
                            layout.lh(engine, &st) + PARA_GAP
                        });
                    let top = line_y;
                    line_y += h;
                    if target_y >= top && target_y <= line_y {
                        Some(wisp_doc::edit::ObjPos {
                            obj: obj.id,
                            offset: 0,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            wisp_doc::ObjKind::Blockquote => hit_test_text_obj(
                engine,
                theme,
                obj,
                &mut line_y,
                target_y,
                x,
                layout,
                QUOTE_INSET,
                page_w,
            ),
            wisp_doc::ObjKind::TaskItem => hit_test_text_obj(
                engine,
                theme,
                obj,
                &mut line_y,
                target_y,
                x,
                layout,
                16.0,
                page_w,
            ),
            wisp_doc::ObjKind::ThematicBreak => {
                let top = line_y;
                line_y += 24.0;
                if target_y >= top && target_y <= line_y {
                    Some(wisp_doc::edit::ObjPos {
                        obj: obj.id,
                        offset: 0,
                    })
                } else {
                    None
                }
            }
            wisp_doc::ObjKind::Table => hit_test_text_obj(
                engine,
                theme,
                obj,
                &mut line_y,
                target_y,
                x,
                layout,
                0.0,
                page_w,
            ),
            _ => None,
        };
        if let Some(byte) = hit {
            return byte;
        }
    }

    if let Some(&last_id) = doc.children(doc.root()).last() {
        wisp_doc::edit::ObjPos::end_of(doc.get(last_id))
    } else {
        wisp_doc::edit::ObjPos::start_of(doc.root())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_doc::{Doc, Obj, Span};

    #[test]
    fn highlight_offsets_map_linear_body_bytes_to_object_bytes() {
        let mut doc = Doc::new();
        let first = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("alpha")]));
        let second = doc.push_child(doc.root(), Obj::paragraph(vec![Span::plain("beta")]));
        let segments = linear_segments(&doc);
        let highlights = [Highlight {
            lo: 7,
            hi: 9,
            color: 123,
        }];

        assert!(
            highlight_offsets_for_obj(&segments, doc.get(first), &highlights).is_empty(),
            "range starts after the first block plus the blank separator"
        );
        assert_eq!(
            highlight_offsets_for_obj(&segments, doc.get(second), &highlights),
            vec![(0, 2, 123)]
        );
    }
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
