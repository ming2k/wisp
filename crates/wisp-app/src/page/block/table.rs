//! GFM pipe-tables: scan + paint + hit-test.
//!
//! A table starts where a `|...|` row is followed by a `|---|---|` separator
//! row. Column widths are pre-computed from the widest cell across every row
//! so all rows align. When the caret is on any of the table's source lines we
//! render the raw `| a | b |` text so the user can edit cells directly.

use wisp_render::{flux, style, Style, TextEngine, Theme};

use crate::page::common::{Layout, MARGIN, TABLE_CELL_PAD, TABLE_GAP};

/// A GFM pipe-table block: header row, optional separator, zero or more body
/// rows. Column widths are pre-computed so every row aligns.
pub(crate) struct TableBlock {
    /// Source-line index of the first row (the header).
    pub(crate) first_line: usize,
    /// Source-line index past the last row.
    pub(crate) last_line_exclusive: usize,
    /// Per-row cells (header is `rows[0]`).
    pub(crate) rows: Vec<Vec<String>>,
    /// Pre-computed column widths in logical pixels, including cell padding.
    pub(crate) widths: Vec<f32>,
}

/// Paint a [`TableBlock`]. When the caret is on any of its source lines we
/// render the raw `| a | b |` text so the user can edit cell contents
/// directly; otherwise each cell is laid out in its pre-computed column.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_table(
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

/// Reconstruct the source form `| a | b |` from a parsed cell list.
pub(crate) fn reconstruct_table_line(cells: &[String]) -> String {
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
pub(crate) fn scan_tables(
    body: &str,
    engine: &TextEngine,
    body_px: f32,
    theme: Theme,
) -> Vec<TableBlock> {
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
pub(crate) fn parse_table_row(line: &str) -> Option<Vec<String>> {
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
pub(crate) fn is_table_separator(line: &str) -> bool {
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
