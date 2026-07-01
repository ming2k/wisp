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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl SelectionRect {
    fn union(self, other: SelectionRect) -> SelectionRect {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        SelectionRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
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

#[derive(Clone, Copy)]
struct DrawRun {
    lo: usize,
    hi: usize,
    style: wisp_render::Style,
    code_bg: bool,
    strikethrough: bool,
}

#[derive(Clone, Copy)]
struct LinearSegment {
    start: usize,
    end: usize,
    id: wisp_doc::ObjId,
}

fn page_content_width(page_w: f32) -> f32 {
    (page_w - MARGIN * 2.0).min(720.0).max(80.0)
}

fn block_surface_rect(y: f32, h: f32, page_w: f32) -> (f32, f32, f32, f32) {
    let x = MARGIN - 14.0;
    let w = page_content_width(page_w) + 28.0;
    let top = y - 5.0;
    let bottom = y + (h - PARA_GAP * 0.5).max(0.0);
    (x, top, w, (bottom - top).max(12.0))
}

fn paint_block_surface(
    canvas: &flux::Canvas,
    theme: Theme,
    y: f32,
    h: f32,
    page_w: f32,
    hovered: bool,
    selected: bool,
) {
    if !hovered && !selected {
        return;
    }
    let (x, top, w, height) = block_surface_rect(y, h, page_w);
    let fill = if selected {
        theme
            .accent
            .with_alpha(if theme.is_dark() { 54 } else { 34 })
    } else {
        theme
            .muted
            .with_alpha(if theme.is_dark() { 28 } else { 18 })
    };
    canvas.fill_rect(x, top, w, height, fill.to_flux());
    if selected {
        canvas.fill_rect(x, top, 3.0, height, theme.accent.with_alpha(210).to_flux());
    }
}

fn task_checkbox_size(layout: &Layout) -> f32 {
    (layout.body_px * 0.82).clamp(12.0, 18.0)
}

fn task_checkbox_advance(layout: &Layout) -> f32 {
    task_checkbox_size(layout) + 10.0
}

fn task_checkbox_hit_range(layout: &Layout) -> (f32, f32) {
    let x0 = MARGIN + 16.0;
    (x0, x0 + task_checkbox_advance(layout))
}

fn text_prefix_advance(engine: &TextEngine, theme: Theme, layout: &Layout, prefix: &str) -> f32 {
    if prefix.is_empty() {
        0.0
    } else {
        let st = style(layout.body_px, theme.muted);
        engine.measure(prefix, &st).width
    }
}

fn paint_task_checkbox(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    layout: &Layout,
    x: f32,
    line_y: f32,
    text_h: f32,
    checked: bool,
) {
    let size = task_checkbox_size(layout);
    let box_y = line_y + ((text_h - size) * 0.5).max(0.0);
    let border = 1.5;
    let color = if checked { theme.accent } else { theme.muted };

    if checked {
        canvas.fill_rect(x, box_y, size, size, theme.accent.to_flux());
        let check_st = style(layout.body_px * 0.82, Rgba::rgb(255, 255, 255)).with_weight(700.0);
        engine.draw(canvas, x + size * 0.18, box_y - size * 0.18, "✓", &check_st);
    } else {
        canvas.fill_rect(
            x,
            box_y,
            size,
            size,
            theme
                .background
                .with_alpha(if theme.is_dark() { 80 } else { 180 })
                .to_flux(),
        );
        canvas.fill_rect(x, box_y, size, border, color.to_flux());
        canvas.fill_rect(x, box_y + size - border, size, border, color.to_flux());
        canvas.fill_rect(x, box_y, border, size, color.to_flux());
        canvas.fill_rect(x + size - border, box_y, border, size, color.to_flux());
    }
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
        out.push_str(&span.text);
        let hi = out.len();
        if hi > lo {
            runs.push(DrawRun {
                lo,
                hi,
                style: style_for_marks(layout, theme, obj, &span.marks),
                code_bg: span.marks.is_code(),
                strikethrough: span
                    .marks
                    .0
                    .iter()
                    .any(|m| matches!(m, wisp_doc::Mark::Strikethrough)),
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
                strikethrough: false,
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
                strikethrough: false,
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
                strikethrough: false,
            });
        }
        wisp_doc::ObjData::ThematicBreak | wisp_doc::ObjData::Page { .. } => {}
    }
    (text, runs)
}

fn table_cell_text(cell: &[wisp_doc::Span]) -> String {
    cell.iter().map(|span| span.text.as_str()).collect()
}

fn table_columns(obj: &wisp_doc::Obj) -> usize {
    match &obj.data {
        wisp_doc::ObjData::Table { header, rows, .. } => rows
            .iter()
            .map(|row| row.len())
            .chain(std::iter::once(header.len()))
            .max()
            .unwrap_or(0),
        _ => 0,
    }
}

fn table_widths(
    engine: &TextEngine,
    theme: Theme,
    obj: &wisp_doc::Obj,
    layout: &Layout,
) -> Vec<f32> {
    let cols = table_columns(obj);
    let mut widths = vec![0.0f32; cols];
    let body_st = style(layout.body_px, theme.text);
    let header_st = body_st.with_weight(700.0);
    if let wisp_doc::ObjData::Table { header, rows, .. } = &obj.data {
        for (i, cell) in header.iter().enumerate() {
            widths[i] = widths[i].max(engine.measure(&table_cell_text(cell), &header_st).width);
        }
        for row in rows {
            for (i, cell) in row.iter().enumerate() {
                widths[i] = widths[i].max(engine.measure(&table_cell_text(cell), &body_st).width);
            }
        }
    }
    for width in &mut widths {
        *width = (*width + TABLE_CELL_PAD * 2.0).max(64.0);
    }
    widths
}

fn table_height(engine: &TextEngine, theme: Theme, obj: &wisp_doc::Obj, layout: &Layout) -> f32 {
    let row_count = match &obj.data {
        wisp_doc::ObjData::Table { header, rows, .. } if !header.is_empty() => 1 + rows.len(),
        _ => 0,
    };
    if row_count == 0 {
        return PARA_GAP;
    }
    let st = style(layout.body_px, theme.text);
    let row_h = layout
        .lh(engine, &st)
        .max(layout.text_h(engine, &st) + TABLE_GAP * 2.0);
    row_h * row_count as f32 + PARA_GAP
}

fn paint_table_obj(
    canvas: &flux::Canvas,
    engine: &TextEngine,
    theme: Theme,
    obj: &wisp_doc::Obj,
    y: f32,
    layout: &Layout,
    page_w: f32,
) -> f32 {
    let wisp_doc::ObjData::Table { header, rows, .. } = &obj.data else {
        return y;
    };
    if header.is_empty() {
        return y + PARA_GAP;
    }
    let widths = table_widths(engine, theme, obj, layout);
    let total_w: f32 = widths.iter().sum::<f32>().min(page_content_width(page_w));
    let body_st = style(layout.body_px, theme.text);
    let header_st = body_st.with_weight(700.0);
    let row_h = layout
        .lh(engine, &body_st)
        .max(layout.text_h(engine, &body_st) + TABLE_GAP * 2.0);
    let mut row_y = y;
    let paint_row = |row: &[Vec<wisp_doc::Span>], row_y: f32, header_row: bool, odd: bool| {
        let row_bg = if header_row {
            theme.code_bg
        } else if odd {
            theme
                .muted
                .with_alpha(if theme.is_dark() { 26 } else { 16 })
        } else {
            theme.background.with_alpha(0)
        };
        canvas.fill_rect(MARGIN, row_y, total_w, row_h, row_bg.to_flux());
        canvas.fill_rect(
            MARGIN,
            row_y + row_h - 1.0,
            total_w,
            1.0,
            theme
                .muted
                .with_alpha(if header_row { 72 } else { 34 })
                .to_flux(),
        );
        let mut x = MARGIN;
        for (i, width) in widths.iter().enumerate() {
            if x >= MARGIN + total_w {
                break;
            }
            let width = (*width).min(MARGIN + total_w - x);
            if i > 0 {
                canvas.fill_rect(x, row_y, 1.0, row_h, theme.muted.with_alpha(45).to_flux());
            }
            if let Some(cell) = row.get(i) {
                let st = if header_row { header_st } else { body_st };
                let text = table_cell_text(cell);
                let text_w = engine.measure(&text, &st).width;
                let text_x = match &obj.data {
                    wisp_doc::ObjData::Table { aligns, .. } => match aligns.get(i) {
                        Some(wisp_doc::Align::Right) => x + width - TABLE_CELL_PAD - text_w,
                        Some(wisp_doc::Align::Center) => {
                            x + ((width - text_w) * 0.5).max(TABLE_CELL_PAD)
                        }
                        _ => x + TABLE_CELL_PAD,
                    },
                    _ => x + TABLE_CELL_PAD,
                };
                engine.draw(
                    canvas,
                    text_x.max(x + TABLE_CELL_PAD),
                    row_y + TABLE_GAP,
                    &text,
                    &st,
                );
            }
            x += width;
        }
    };

    paint_row(header, row_y, true, false);
    row_y += row_h;
    for (idx, row) in rows.iter().enumerate() {
        paint_row(row, row_y, false, idx % 2 == 1);
        row_y += row_h;
    }
    row_y + PARA_GAP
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
        if run.strikethrough {
            canvas.fill_rect(
                x,
                y + text_h * 0.58,
                w,
                1.25,
                theme.muted.with_alpha(210).to_flux(),
            );
        }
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
    checkbox: Option<bool>,
    indent: f32,
    page_w: f32,
) -> f32 {
    let (text, runs) = text_and_runs_for_obj(layout, theme, obj);
    let fallback = style_for_obj(layout, theme, obj);
    let lh = layout.lh(engine, &fallback);
    let text_h = layout.text_h(engine, &fallback);
    let x = MARGIN + indent;
    let pst = style(layout.body_px, theme.muted);
    let prefix_w = if checkbox.is_some() {
        task_checkbox_advance(layout)
    } else {
        text_prefix_advance(engine, theme, layout, prefix)
    };
    let text_x = x + prefix_w;
    let content_w = (page_w - MARGIN * 2.0 - indent - prefix_w).max(40.0);
    let line_ranges = wrapped_ranges(engine, &text, &runs, &fallback, content_w);

    if matches!(obj.kind, wisp_doc::ObjKind::Code) {
        let code_w = page_content_width(page_w) + 20.0;
        canvas.fill_rect(
            MARGIN - 10.0,
            y - 4.0,
            code_w,
            lh * line_ranges.len() as f32 + 8.0,
            theme.code_bg.to_flux(),
        );
        canvas.fill_rect(
            MARGIN - 10.0,
            y - 4.0,
            3.0,
            lh * line_ranges.len() as f32 + 8.0,
            theme.muted.with_alpha(70).to_flux(),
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
        if i == 0 {
            if let Some(checked) = checkbox {
                paint_task_checkbox(canvas, engine, theme, layout, x, line_y, text_h, checked);
            }
        }
        if i == 0 && checkbox.is_none() && !prefix.is_empty() {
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

#[allow(clippy::too_many_arguments)]
fn selection_rect_for_text_obj(
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    obj: &wisp_doc::Obj,
    y: f32,
    layout: &Layout,
    selection: Option<wisp_doc::edit::ObjRange>,
    indent: f32,
    prefix_w: f32,
    page_w: f32,
) -> Option<SelectionRect> {
    let (text, runs) = text_and_runs_for_obj(layout, theme, obj);
    let (sel_lo, sel_hi) = selection_offsets_for_obj(doc, obj, selection)?;
    if sel_lo >= sel_hi {
        return None;
    }
    let sel_lo = char_to_byte(&text, sel_lo);
    let sel_hi = char_to_byte(&text, sel_hi);
    let fallback = style_for_obj(layout, theme, obj);
    let lh = layout.lh(engine, &fallback);
    let text_h = layout.text_h(engine, &fallback);
    let text_x = MARGIN + indent + prefix_w;
    let content_w = (page_w - MARGIN * 2.0 - indent - prefix_w).max(40.0);
    let line_ranges = wrapped_ranges(engine, &text, &runs, &fallback, content_w);

    let mut rect: Option<SelectionRect> = None;
    let mut line_y = y;
    for range in line_ranges {
        let lo = sel_lo.max(range.start);
        let hi = sel_hi.min(range.end);
        if hi > lo {
            let x0 = measure_range(engine, &text, &runs, range.start..lo);
            let x1 = measure_range(engine, &text, &runs, range.start..hi);
            let fragment = SelectionRect {
                x: text_x + x0,
                y: line_y,
                w: (x1 - x0).max(2.0),
                h: text_h,
            };
            rect = Some(match rect {
                Some(existing) => existing.union(fragment),
                None => fragment,
            });
        }
        line_y += lh;
    }
    rect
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
    prefix_w: f32,
    page_w: f32,
) -> Option<wisp_doc::edit::ObjPos> {
    let (text, runs) = text_and_runs_for_obj(layout, theme, obj);
    let fallback = style_for_obj(layout, theme, obj);
    let lh = layout.lh(engine, &fallback);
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
    let rel_x = (x - MARGIN - indent - prefix_w).max(0.0);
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
    prefix_w: f32,
    page_w: f32,
) -> f32 {
    let (text, runs) = text_and_runs_for_obj(layout, theme, obj);
    let fallback = style_for_obj(layout, theme, obj);
    let lh = layout.lh(engine, &fallback);
    let content_w = (page_w - MARGIN * 2.0 - indent - prefix_w).max(40.0);
    let line_ranges = wrapped_ranges(engine, &text, &runs, &fallback, content_w);
    lh * line_ranges.len() as f32 + PARA_GAP
}

/// Return the visible page-local bounding rect for the text part of a
/// selection. The rect uses the same coordinate space as [`paint_note`]:
/// x is page-local, y is viewport-local after subtracting `scroll_y`.
#[allow(clippy::too_many_arguments)]
pub fn selection_rect_note(
    engine: &TextEngine,
    theme: Theme,
    doc: &wisp_doc::Doc,
    selection: Option<wisp_doc::edit::ObjRange>,
    images: &ImageCache,
    page_w: f32,
    scroll_y: f32,
    layout: &Layout,
) -> Option<SelectionRect> {
    let selection = selection?;
    let mut y = MARGIN - scroll_y;
    let mut rect: Option<SelectionRect> = None;

    for id in doc.children(doc.root()) {
        let obj = doc.get(*id);
        let fragment = match obj.kind {
            wisp_doc::ObjKind::Heading | wisp_doc::ObjKind::Paragraph | wisp_doc::ObjKind::Code => {
                selection_rect_for_text_obj(
                    engine,
                    theme,
                    doc,
                    obj,
                    y,
                    layout,
                    Some(selection),
                    0.0,
                    0.0,
                    page_w,
                )
            }
            wisp_doc::ObjKind::Bullet => {
                let prefix_w = text_prefix_advance(engine, theme, layout, "•  ");
                selection_rect_for_text_obj(
                    engine,
                    theme,
                    doc,
                    obj,
                    y,
                    layout,
                    Some(selection),
                    16.0,
                    prefix_w,
                    page_w,
                )
            }
            wisp_doc::ObjKind::Blockquote => selection_rect_for_text_obj(
                engine,
                theme,
                doc,
                obj,
                y,
                layout,
                Some(selection),
                QUOTE_INSET,
                0.0,
                page_w,
            ),
            wisp_doc::ObjKind::TaskItem => selection_rect_for_text_obj(
                engine,
                theme,
                doc,
                obj,
                y,
                layout,
                Some(selection),
                16.0,
                task_checkbox_advance(layout),
                page_w,
            ),
            _ => None,
        };
        if let Some(fragment) = fragment {
            rect = Some(match rect {
                Some(existing) => existing.union(fragment),
                None => fragment,
            });
        }
        y += object_height(engine, theme, obj, images, layout, page_w);
    }

    rect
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
            text_obj_height(engine, theme, obj, layout, 0.0, 0.0, page_w)
        }
        wisp_doc::ObjKind::Bullet => {
            let prefix_w = text_prefix_advance(engine, theme, layout, "•  ");
            text_obj_height(engine, theme, obj, layout, 16.0, prefix_w, page_w)
        }
        wisp_doc::ObjKind::TaskItem => text_obj_height(
            engine,
            theme,
            obj,
            layout,
            16.0,
            task_checkbox_advance(layout),
            page_w,
        ),
        wisp_doc::ObjKind::Blockquote => {
            text_obj_height(engine, theme, obj, layout, QUOTE_INSET, 0.0, page_w)
        }
        wisp_doc::ObjKind::Table => table_height(engine, theme, obj, layout),
        wisp_doc::ObjKind::Image => {
            if let wisp_doc::ObjData::Image { src, .. } = &obj.data {
                images
                    .get(src)
                    .map(|img| {
                        let w = (img.width as f32).min(page_content_width(page_w));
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
                let (hit_x0, hit_x1) = task_checkbox_hit_range(layout);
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

fn block_end_offset(obj: &wisp_doc::Obj) -> usize {
    if obj.kind.is_text_bearing() {
        obj.text_len()
    } else {
        1
    }
}

fn selection_covers_obj(
    doc: &wisp_doc::Doc,
    obj: &wisp_doc::Obj,
    selection: Option<wisp_doc::edit::ObjRange>,
) -> bool {
    let Some(range) = selection else {
        return false;
    };
    let index = |id| {
        doc.children(doc.root())
            .iter()
            .position(|&child| child == id)
    };
    let (Some(from), Some(to), Some(cur)) =
        (index(range.from.obj), index(range.to.obj), index(obj.id))
    else {
        return false;
    };
    let lo = from.min(to);
    let hi = from.max(to);
    if cur < lo || cur > hi {
        return false;
    }
    if from == to {
        range.from.offset == 0 && range.to.offset == block_end_offset(obj)
    } else {
        true
    }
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

fn paint_block_drag_preview(
    canvas: &flux::Canvas,
    theme: Theme,
    cursor_y: f32,
    block_h: f32,
    page_w: f32,
) {
    let (x, _top, w, h) = block_surface_rect(cursor_y - 10.0, block_h, page_w);
    let y = cursor_y - 10.0;
    wisp_render::fill_round_rect(
        canvas,
        x,
        y,
        w,
        h,
        4.0,
        theme
            .background
            .with_alpha(if theme.is_dark() { 172 } else { 205 })
            .to_flux(),
    );
    wisp_render::stroke_round_rect(
        canvas,
        x,
        y,
        w,
        h,
        4.0,
        theme.accent.with_alpha(140).to_flux(),
        1.0,
    );
    canvas.fill_rect(x, y, 3.0, h, theme.accent.with_alpha(160).to_flux());
    paint_block_handle(canvas, theme, y + 5.0, true);
}

fn set_atomic_block_caret(
    caret: Option<wisp_doc::edit::ObjPos>,
    selection: Option<wisp_doc::edit::ObjRange>,
    obj: &wisp_doc::Obj,
    y: f32,
    height: f32,
    width: f32,
    caret_box: &mut Option<(f32, f32, f32)>,
) {
    if selection.is_some() {
        return;
    }
    let Some(pos) = caret else {
        return;
    };
    if pos.obj != obj.id {
        return;
    }
    let x = if pos.offset == 0 {
        MARGIN - 6.0
    } else {
        MARGIN + width + 6.0
    };
    *caret_box = Some((x, y, height.max(16.0)));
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
    drag_preview: Option<(wisp_doc::ObjId, f32)>,
    caret_visible: bool,
) -> PageMetrics {
    let mut y = MARGIN - scroll_y;
    let mut caret_box: Option<(f32, f32, f32)> = None;
    let caret_advance = layout.lh(engine, &style(layout.body_px, theme.text));
    let segments = linear_segments(doc);
    let mut drag_preview_height = None;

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
        let selected_block = selection_covers_obj(doc, obj, selection);
        let hovered = hovered_block == Some(obj.id);
        let block_h = object_height(engine, theme, obj, images, layout, page_w);
        if drag_preview.is_some_and(|(dragged, _)| dragged == obj.id) {
            drag_preview_height = Some(block_h);
        }
        paint_block_surface(canvas, theme, y, block_h, page_w, hovered, selected_block);
        if hovered || selected_block {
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
                    None,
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
                    None,
                    16.0,
                    page_w,
                )
            }
            wisp_doc::ObjKind::Image => {
                if let wisp_doc::ObjData::Image { alt, src } = &obj.data {
                    if let Some(img) = images.get(src) {
                        let max_w = page_content_width(page_w);
                        let w = (img.width as f32).min(max_w);
                        let h = w * img.height as f32 / img.width.max(1) as f32;
                        canvas.fill_rect(
                            MARGIN - 4.0,
                            y - 4.0,
                            w + 8.0,
                            h + 8.0,
                            theme
                                .muted
                                .with_alpha(if theme.is_dark() { 28 } else { 18 })
                                .to_flux(),
                        );
                        canvas.draw_image(&img.image, MARGIN, y, w, h);
                        set_atomic_block_caret(caret, selection, obj, y, h, w, &mut caret_box);
                        y + h + PARA_GAP
                    } else {
                        let label = if alt.is_empty() {
                            src.clone()
                        } else {
                            format!("{alt}  {src}")
                        };
                        let st = style(layout.body_px, theme.muted);
                        let m = engine.measure(&label, &st);
                        let h = layout.lh(engine, &st);
                        let box_w = page_content_width(page_w);
                        canvas.fill_rect(
                            MARGIN,
                            y - 2.0,
                            box_w,
                            h + 4.0,
                            theme
                                .code_bg
                                .with_alpha(if theme.is_dark() { 150 } else { 190 })
                                .to_flux(),
                        );
                        canvas.fill_rect(
                            MARGIN,
                            y - 2.0,
                            3.0,
                            h + 4.0,
                            theme.muted.with_alpha(120).to_flux(),
                        );
                        engine.draw(canvas, MARGIN + 12.0, y, &label, &st);
                        set_atomic_block_caret(
                            caret,
                            selection,
                            obj,
                            y,
                            h,
                            m.width + 12.0,
                            &mut caret_box,
                        );
                        y + h + PARA_GAP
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
                    None,
                    QUOTE_INSET,
                    page_w,
                )
            }
            wisp_doc::ObjKind::TaskItem => {
                let checked = match &obj.data {
                    wisp_doc::ObjData::TaskItem { checked, .. } => *checked,
                    _ => false,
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
                    "",
                    Some(checked),
                    16.0,
                    page_w,
                )
            }
            wisp_doc::ObjKind::ThematicBreak => {
                let w = page_content_width(page_w);
                canvas.fill_rect(
                    MARGIN,
                    y + 11.0,
                    w,
                    1.0,
                    theme.muted.with_alpha(120).to_flux(),
                );
                set_atomic_block_caret(caret, selection, obj, y, 24.0, w, &mut caret_box);
                y + 24.0
            }
            wisp_doc::ObjKind::Table => {
                let _ = (doc, highlights);
                let next_y = paint_table_obj(canvas, engine, theme, obj, y, layout, page_w);
                let w = page_content_width(page_w);
                set_atomic_block_caret(caret, selection, obj, y, next_y - y, w, &mut caret_box);
                next_y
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

    if let (Some((_, cursor_y)), Some(block_h)) = (drag_preview, drag_preview_height) {
        paint_block_drag_preview(canvas, theme, cursor_y, block_h, page_w);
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
                text_prefix_advance(engine, theme, layout, "•  "),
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
                0.0,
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
                task_checkbox_advance(layout),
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
            wisp_doc::ObjKind::Table => {
                let top = line_y;
                line_y += table_height(engine, theme, obj, layout);
                if target_y >= top && target_y <= line_y {
                    Some(wisp_doc::edit::ObjPos {
                        obj: obj.id,
                        offset: 0,
                    })
                } else {
                    None
                }
            }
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

    #[test]
    fn text_runs_preserve_soft_break_newlines() {
        let obj = Obj::paragraph(vec![Span::plain("first\nsecond")]);
        let (text, runs) = text_and_runs_for_obj(&Layout::DEFAULT, Theme::light(), &obj);

        assert_eq!(text, "first\nsecond");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].lo, 0);
        assert_eq!(runs[0].hi, text.len());
    }

    #[test]
    fn table_helpers_read_typed_table_cells() {
        let obj = Obj::table(
            vec![wisp_doc::Align::None, wisp_doc::Align::Right],
            vec![vec![Span::plain("Name")], vec![Span::plain("Status")]],
            vec![vec![vec![Span::plain("wisp")], vec![Span::plain("ok")]]],
        );

        assert_eq!(table_columns(&obj), 2);
        match &obj.data {
            wisp_doc::ObjData::Table { rows, .. } => {
                assert_eq!(table_cell_text(&rows[0][1]), "ok");
            }
            other => panic!("expected table, got {other:?}"),
        }
    }

    #[test]
    fn selection_covers_non_text_block_selection() {
        let mut doc = Doc::new();
        let rule = doc.push_child(doc.root(), Obj::thematic_break());
        let selection = wisp_doc::edit::ObjRange {
            from: wisp_doc::edit::ObjPos::start_of(rule),
            to: wisp_doc::edit::ObjPos {
                obj: rule,
                offset: 1,
            },
        };

        assert!(selection_covers_obj(&doc, doc.get(rule), Some(selection)));
    }

    #[test]
    fn task_checkbox_hit_range_tracks_drawn_control_geometry() {
        let layout = Layout::DEFAULT;
        let (x0, x1) = task_checkbox_hit_range(&layout);

        assert_eq!(x0, MARGIN + 16.0);
        assert!(((x1 - x0) - task_checkbox_advance(&layout)).abs() < 0.001);
        assert!(task_checkbox_advance(&layout) > task_checkbox_size(&layout));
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
