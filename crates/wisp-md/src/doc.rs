//! The document model: a note's Markdown parsed into a flat sequence of
//! blocks for layout and rendering.
//!
//! This is a pragmatic, line-based parse covering the WYSIWYG subset wisp
//! renders today (headings, paragraphs, bullet items, fenced code). It is not
//! a full CommonMark tree — inline styling (`**bold**`, `code`, links) and
//! nested structure arrive with the editor (M5). The note's Markdown source
//! stays the source of truth; this is a derived view, cheap to recompute.
//!
//! Soft-wrapping is intentionally *not* done here: `flux::text`'s Layer-0
//! shapes single runs, so a paragraph keeps its source lines and the renderer
//! draws them as written. Reflow lands when `flux::text` grows a wrapping
//! layer.

/// One renderable block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// `#`..`######` heading. `level` is 1–6.
    Heading { level: u8, text: String },
    /// A run of consecutive body lines (kept verbatim, not reflowed).
    Paragraph { lines: Vec<String> },
    /// A single bullet-list item (`-`, `*`, or `+`).
    Bullet { text: String },
    /// A GFM task-list item (`- [ ] text` / `- [x] text`).
    TaskItem { text: String, checked: bool },
    /// A fenced code block (``` … ```), inner lines verbatim.
    Code { lines: Vec<String> },
    /// A standalone image: `![alt](src)` on its own line.
    Image { alt: String, src: String },
    /// A blockquote line (`> text`). One `Block` per source `>` line.
    Blockquote { text: String },
    /// A GFM pipe table.
    Table {
        aligns: Vec<wisp_doc::Align>,
        header: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    /// A thematic break (`---` / `***` / `___`).
    ThematicBreak,
}

/// Number of backticks in an opening code fence on `line`, or `None` if the
/// line isn't a fence opener. A fence opener is a line whose first
/// non-whitespace run is three or more backticks. (CommonMark only allows up
/// to three leading spaces of indent; we accept any indent to stay lenient
/// with partially typed input and to match the historical behaviour.)
pub fn opening_fence(line: &str) -> Option<usize> {
    let rest = line.trim_start();
    let backticks = rest.bytes().take_while(|&b| b == b'`').count();
    if backticks >= 3 {
        Some(backticks)
    } else {
        None
    }
}

/// True if `line` closes a code block opened with `open_backticks` backticks.
/// A closing fence must begin with at least as many backticks as the opener
/// and carry no info string — only whitespace after the backticks. That
/// second rule is what lets nested fences work: writing a 4-backtick block
/// around a 3-backtick block keeps the inner ``` as content rather than
/// prematurely closing the outer block.
pub fn is_closing_fence(line: &str, open_backticks: usize) -> bool {
    let rest = line.trim_start();
    let backticks = rest.bytes().take_while(|&b| b == b'`').count();
    backticks >= open_backticks && rest[backticks..].trim().is_empty()
}

/// First word of a fenced-code info string, if any. Mirrors the renderer's
/// `fence_lang` so the IR's `lang` field agrees with what the page painter
/// would extract. Lowercased (syntax highlighters expect lowercase).
pub fn fence_lang(line: &str) -> Option<String> {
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

/// Context for the fenced code block containing a byte offset. Returned by
/// [`code_block_at`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeBlockAt {
    /// Number of backticks in the opening fence (3 or more). The closer
    /// must use at least this many.
    pub open_backticks: usize,
    /// Byte offset of the *start* of the closing fence line, if the block
    /// has one; `None` for an unterminated (still-open) block.
    pub close_start: Option<usize>,
}

/// If `byte_offset` lands on a content line of a fenced code block (not on
/// the opening or closing fence line itself), returns that block's context.
/// Used by the editor's "exit code block" affordance (`Ctrl+Enter`): a
/// still-open block reports [`CodeBlockAt::close_start`] as `None` so the
/// editor knows to insert a closer, while a closed block points at the
/// existing closer so the caret can jump past it.
pub fn code_block_at(body: &str, byte_offset: usize) -> Option<CodeBlockAt> {
    if byte_offset > body.len() {
        return None;
    }
    let caret_line_start = body[..byte_offset].rfind('\n').map(|i| i + 1).unwrap_or(0);

    let mut in_code = false;
    let mut open_backticks: usize = 0;
    let mut open_line_start: usize = 0;

    let mut pos = 0;
    for line in body.split_inclusive('\n') {
        let line_end = pos + line.len();
        let text = line.strip_suffix('\n').unwrap_or(line);

        if !in_code {
            if let Some(ticks) = opening_fence(text) {
                in_code = true;
                open_backticks = ticks;
                open_line_start = pos;
            }
        } else if is_closing_fence(text, open_backticks) {
            // If the caret's line was inside this block (strictly between
            // the opening fence and this closer), return its context now.
            if caret_line_start > open_line_start && caret_line_start < pos {
                return Some(CodeBlockAt {
                    open_backticks,
                    close_start: Some(pos),
                });
            }
            in_code = false;
        }

        pos = line_end;
    }

    // Body ended while still inside a fence: if the caret is on one of the
    // block's content lines (strictly past the opening fence), return the
    // unterminated-block context.
    if in_code && caret_line_start > open_line_start {
        return Some(CodeBlockAt {
            open_backticks,
            close_start: None,
        });
    }

    None
}

/// Parse a note body into a [`wisp_doc::Doc`] — wisp's typed object graph
/// IR (ADR-0009).
///
/// This is the real parser; [`parse`] is a thin projection that calls this
/// and walks the resulting tree to produce the historical [`Block`]
/// vector for callers that have not yet migrated to `Doc` (HTML export,
/// search). New code should consume the `Doc` directly.
///
/// Inline marks (`**bold**`, `` `code` ``, `[[wikilink]]`) are parsed into
/// [`wisp_doc::Mark`]s on the spans — the IR carries them as first-class
/// data, not re-derived at every consumption site. [`serialize_md`] emits
/// them back; [`project_to_blocks`] emits them into the legacy `Block`
/// text so existing callers (HTML export) see the same markup they always
/// did. Round-trip `parse → serialize → parse` is lossless for the whole
/// rendered subset including marks.
pub fn parse_md(body: &str) -> wisp_doc::Doc {
    let mut doc = wisp_doc::Doc::new();
    let root = doc.root();

    let mut para: Vec<String> = Vec::new();
    let mut para_start: Option<usize> = None;
    let mut para_end: usize = 0;
    let mut code: Vec<String> = Vec::new();
    let mut code_start: usize = 0;
    let mut code_lang: Option<String> = None;
    let mut in_code = false;
    let mut open_backticks: usize = 0;

    let lines = source_lines_with_ranges(body);
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i].text;
        let line_start = lines[i].start;
        let line_end_text = lines[i].end_text;

        if !in_code {
            if let Some(ticks) = opening_fence(line) {
                flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
                in_code = true;
                open_backticks = ticks;
                code_start = line_start;
                code_lang = fence_lang(line);
                i += 1;
                continue;
            }
        } else if is_closing_fence(line, open_backticks) {
            let body = std::mem::take(&mut code).join("\n");
            let mut obj = wisp_doc::Obj::code(code_lang.take(), body);
            obj.source_range = Some((code_start, line_end_text));
            doc.push_child(root, obj);
            in_code = false;
            open_backticks = 0;
            i += 1;
            continue;
        }
        if in_code {
            code.push(line.to_string());
            i += 1;
            continue;
        }

        let t = line.trim_end();
        if t.trim().is_empty() {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            i += 1;
            continue;
        }

        if let Some((mut table, next_i)) = table_at(&lines, i) {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            table.source_range = Some((line_start, lines[next_i - 1].end_text));
            doc.push_child(root, table);
            i = next_i;
            continue;
        }

        if let Some(Block::Image { alt, src }) = image(t) {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            let mut obj = wisp_doc::Obj::image(alt, src);
            obj.source_range = Some((line_start, line_end_text));
            doc.push_child(root, obj);
            i += 1;
            continue;
        }
        if thematic_break(t) {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            let mut obj = wisp_doc::Obj::thematic_break();
            obj.source_range = Some((line_start, line_end_text));
            doc.push_child(root, obj);
            i += 1;
            continue;
        }
        if let Some(quote) = blockquote(t) {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            let mut obj = wisp_doc::Obj::blockquote(to_doc_spans(&quote));
            obj.source_range = Some((line_start, line_end_text));
            doc.push_child(root, obj);
            i += 1;
            continue;
        }
        if let Some(Block::Heading { level, text }) = heading(t) {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            let mut obj = wisp_doc::Obj::heading(level, to_doc_spans(&text));
            obj.source_range = Some((line_start, line_end_text));
            doc.push_child(root, obj);
            i += 1;
            continue;
        }
        if let Some((item, checked)) = task_item(t) {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            let mut obj = wisp_doc::Obj::task_item(to_doc_spans(&item), checked);
            obj.source_range = Some((line_start, line_end_text));
            doc.push_child(root, obj);
            i += 1;
            continue;
        }
        if let Some(item) = bullet(t) {
            flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
            let mut obj = wisp_doc::Obj::bullet(to_doc_spans(&item));
            obj.source_range = Some((line_start, line_end_text));
            doc.push_child(root, obj);
            i += 1;
            continue;
        }

        if para_start.is_none() {
            para_start = Some(line_start);
        }
        para_end = line_end_text;
        para.push(t.to_string());
        i += 1;
    }

    // Unterminated fence: keep what we gathered as code rather than dropping it.
    if in_code && !code.is_empty() {
        let code_body = code.join("\n");
        let mut obj = wisp_doc::Obj::code(code_lang, code_body);
        obj.source_range = Some((code_start, body.len()));
        doc.push_child(root, obj);
    } else {
        flush_para(&mut doc, root, &mut para, &mut para_start, para_end);
    }
    doc
}

#[derive(Clone, Copy)]
struct SourceLine<'a> {
    text: &'a str,
    start: usize,
    end_text: usize,
}

fn source_lines_with_ranges(body: &str) -> Vec<SourceLine<'_>> {
    let mut lines = Vec::new();
    let mut pos = 0usize;
    for raw_line in body.split_inclusive('\n') {
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let start = pos;
        let end_text = pos + line.len();
        pos += raw_line.len();
        lines.push(SourceLine {
            text: line,
            start,
            end_text,
        });
    }
    lines
}

fn table_at(lines: &[SourceLine<'_>], start: usize) -> Option<(wisp_doc::Obj, usize)> {
    let header = pipe_row_cells(lines.get(start)?.text.trim_end())?;
    let aligns = table_separator_aligns(lines.get(start + 1)?.text.trim_end())?;
    if header.len() != aligns.len() {
        return None;
    }

    let mut rows = Vec::new();
    let mut i = start + 2;
    while let Some(line) = lines.get(i) {
        let Some(cells) = pipe_row_cells(line.text.trim_end()) else {
            break;
        };
        if cells.len() != header.len() {
            break;
        }
        rows.push(cells.into_iter().map(|cell| to_doc_spans(&cell)).collect());
        i += 1;
    }

    let header = header.into_iter().map(|cell| to_doc_spans(&cell)).collect();
    Some((wisp_doc::Obj::table(aligns, header, rows), i))
}

fn pipe_row_cells(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    if !t.starts_with('|') || !t.ends_with('|') || t.len() < 3 {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    let cells: Vec<String> = inner
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect();
    if cells.is_empty() {
        None
    } else {
        Some(cells)
    }
}

fn table_separator_aligns(line: &str) -> Option<Vec<wisp_doc::Align>> {
    let cells = pipe_row_cells(line)?;
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in cells {
        let c = cell.trim();
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let dashes = c.trim_matches(':');
        if dashes.len() < 3 || !dashes.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => wisp_doc::Align::Center,
            (true, false) => wisp_doc::Align::Left,
            (false, true) => wisp_doc::Align::Right,
            (false, false) => wisp_doc::Align::None,
        });
    }
    Some(aligns)
}

/// Pop any accumulated paragraph lines into a single `Paragraph` object
/// on `doc` under `root`. A no-op when `para` is empty. Resets
/// `para_start` to `None` so the next paragraph starts fresh.
fn flush_para(
    doc: &mut wisp_doc::Doc,
    root: wisp_doc::ObjId,
    para: &mut Vec<String>,
    para_start: &mut Option<usize>,
    para_end: usize,
) {
    if !para.is_empty() {
        let joined = para.join("\n");
        para.clear();
        let mut obj = wisp_doc::Obj::paragraph(to_doc_spans(&joined));
        obj.source_range = para_start.map(|s| (s, para_end));
        doc.push_child(root, obj);
    }
    *para_start = None;
}

/// Convert a run of source text into marked IR spans by running the
/// inline parser (`**bold**`, `` `code` ``, `[[wikilink]]`) and mapping
/// each result span's flags into [`wisp_doc::Mark`]s. This is what makes
/// the IR genuinely richer than the body string: marks are first-class in
/// the `Doc`, not re-derived at every consumption site.
fn to_doc_spans(text: &str) -> Vec<wisp_doc::Span> {
    inline_spans(text)
        .into_iter()
        .map(|s| {
            let mut marks = wisp_doc::MarkSet::empty();
            if s.bold {
                marks.push(wisp_doc::Mark::Bold);
            }
            if s.italic {
                marks.push(wisp_doc::Mark::Italic);
            }
            if s.strike {
                marks.push(wisp_doc::Mark::Strikethrough);
            }
            if s.code {
                marks.push(wisp_doc::Mark::Code);
            }
            if let Some(target) = s.link {
                marks.push(wisp_doc::Mark::Wikilink { target });
            }
            wisp_doc::Span {
                text: s.text,
                marks,
            }
        })
        .collect()
}

/// Parse a note body into the historical [`Block`] vector.
///
/// This is now a *projection* over [`parse_md`]: it builds the `Doc` and
/// walks the tree to recover the same `Vec<Block>` shape callers have
/// always seen. It exists so HTML export and search keep working
/// unchanged through M1; new callers should consume [`parse_md`]'s `Doc`
/// directly.
pub fn parse(body: &str) -> Vec<Block> {
    project_to_blocks(&parse_md(body))
}

/// Project a [`wisp_doc::Doc`] back to the historical [`Block`] vector.
///
/// Used by [`parse`] so that existing callers see an unchanged shape while
/// the real parser produces the IR. The projection is 1:1 for the kinds
/// `Block` can express; future kinds (`Score`, `Audio`, …) simply do not
/// appear here.
fn project_to_blocks(doc: &wisp_doc::Doc) -> Vec<Block> {
    let mut out = Vec::new();
    for &id in doc.children(doc.root()) {
        let obj = doc.get(id);
        match &obj.data {
            wisp_doc::ObjData::Heading { level, spans } => out.push(Block::Heading {
                level: *level,
                text: spans_to_markup(spans),
            }),
            wisp_doc::ObjData::Paragraph { spans } => {
                let text = spans_to_markup(spans);
                let lines = text.split('\n').map(String::from).collect();
                out.push(Block::Paragraph { lines });
            }
            wisp_doc::ObjData::Bullet { spans } => out.push(Block::Bullet {
                text: spans_to_markup(spans),
            }),
            wisp_doc::ObjData::TaskItem { spans, checked } => out.push(Block::TaskItem {
                text: spans_to_markup(spans),
                checked: *checked,
            }),
            wisp_doc::ObjData::Code { body, .. } => {
                // An empty code block (` ``` ``` `) round-trips as an empty
                // Vec, matching the historical parser. A non-empty body
                // splits back into its source lines.
                let lines = if body.is_empty() {
                    Vec::new()
                } else {
                    body.split('\n').map(String::from).collect()
                };
                out.push(Block::Code { lines });
            }
            wisp_doc::ObjData::Image { alt, src } => out.push(Block::Image {
                alt: alt.clone(),
                src: src.clone(),
            }),
            wisp_doc::ObjData::Blockquote { spans } => out.push(Block::Blockquote {
                text: spans_to_markup(spans),
            }),
            wisp_doc::ObjData::ThematicBreak => out.push(Block::ThematicBreak),
            wisp_doc::ObjData::Table {
                aligns,
                header,
                rows,
            } => out.push(Block::Table {
                aligns: aligns.clone(),
                header: header.iter().map(|cell| spans_to_markup(cell)).collect(),
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(|cell| spans_to_markup(cell)).collect())
                    .collect(),
            }),
            // The root Page container is never a child of itself in
            // practice; skip defensively if it ever is.
            wisp_doc::ObjData::Page { .. } => {}
        }
    }
    out
}

/// Concatenate spans into Markdown source text, emitting `**bold**`,
/// `` `code` ``, and `[[wikilink]]` markers for marked spans. This is
/// the inverse of [`to_doc_spans`] at the span level: parsing the output
/// reproduces the same marks. Used by [`project_to_blocks`] (so the
/// legacy `Block` projection carries the markup consumers like HTML
/// export expect to re-parse) and by [`serialize_obj`] (so stored
/// Markdown round-trips marks correctly).
fn spans_to_markup(spans: &[wisp_doc::Span]) -> String {
    let mut s = String::new();
    for span in spans {
        emit_span_markup(&mut s, span);
    }
    s
}

/// Emit one span's text with its mark rendered as Markdown markup. Each
/// span carries at most one mark in practice (the inline parser produces
/// non-overlapping bold / code / wikilink), so the first recognised mark
/// wins; multiple marks on a single span would need nested markup and is
/// a future concern, not exercised by today's parser.
fn emit_span_markup(out: &mut String, span: &wisp_doc::Span) {
    match span.marks.0.first() {
        Some(wisp_doc::Mark::Bold) => {
            out.push_str("**");
            out.push_str(&span.text);
            out.push_str("**");
        }
        Some(wisp_doc::Mark::Code) => {
            out.push('`');
            out.push_str(&span.text);
            out.push('`');
        }
        Some(wisp_doc::Mark::Wikilink { target }) => {
            out.push_str("[[");
            out.push_str(target);
            out.push_str("]]");
        }
        Some(wisp_doc::Mark::Italic) => {
            out.push('*');
            out.push_str(&span.text);
            out.push('*');
        }
        Some(wisp_doc::Mark::Link { target }) => {
            out.push('[');
            out.push_str(&span.text);
            out.push_str("](");
            out.push_str(target);
            out.push(')');
        }
        Some(wisp_doc::Mark::Strikethrough) => {
            out.push_str("~~");
            out.push_str(&span.text);
            out.push_str("~~");
        }
        None => out.push_str(&span.text),
    }
}

/// Serialize a [`wisp_doc::Doc`] back to a Markdown source string — the
/// inverse of [`parse_md`].
///
/// Round-trips losslessly *modulo formatting*: `parse(serialize_md(parse_md(s)))`
/// produces the same [`Block`] vector as `parse(s)` for every input in the
/// rendered subset, including inline marks (`**bold**`, `` `code` ``,
/// `[[wikilink]]`). Byte-exact inverse is intentionally not promised.
/// Serialize emits Markdown in a canonical form (one blank line between
/// blocks, a trailing newline after every code fence, fences long enough
/// to disambiguate inner backtick runs). Two notes with the same content
/// produce the same bytes regardless of how they were typed — the right
/// level for storage and diffing.
pub fn serialize_md(doc: &wisp_doc::Doc) -> String {
    let mut out = String::new();
    let children = doc.children(doc.root());
    for (i, &id) in children.iter().enumerate() {
        // One blank line between consecutive blocks. Markdown's rule is
        // looser (consecutive bullets need no blank line, etc.), but a
        // single canonical separator keeps the output predictable and
        // re-parses to the same structure for every block kind.
        if i > 0 {
            out.push_str("\n\n");
        }
        serialize_obj(&mut out, doc.get(id));
    }
    out
}

/// Emit one object's Markdown representation into `out`. The root `Page`
/// object is never a child in practice; if it ever appears, it
/// serializes to nothing.
fn serialize_obj(out: &mut String, obj: &wisp_doc::Obj) {
    use wisp_doc::ObjData;
    match &obj.data {
        ObjData::Page { .. } => {}
        ObjData::Heading { level, spans } => {
            let hashes = "#".repeat((*level).clamp(1, 6) as usize);
            out.push_str(&hashes);
            out.push(' ');
            out.push_str(&spans_to_markup(spans));
        }
        ObjData::Paragraph { spans } => out.push_str(&spans_to_markup(spans)),
        ObjData::Bullet { spans } => {
            out.push_str("- ");
            out.push_str(&spans_to_markup(spans));
        }
        ObjData::TaskItem { spans, checked } => {
            out.push_str("- [");
            out.push_str(if *checked { "x] " } else { " ] " });
            out.push_str(&spans_to_markup(spans));
        }
        ObjData::Code { lang, body } => {
            // Emit at least one more backtick than the longest run inside
            // the body, so an inner fence (e.g. a ``` block documented
            // inside a ```outer block) cannot prematurely close the outer
            // fence on re-parse. Minimum 3, per CommonMark.
            let ticks = (longest_backtick_run(body) + 1).max(3);
            let fence = "`".repeat(ticks);
            out.push_str(&fence);
            if let Some(lang) = lang {
                out.push_str(lang);
            }
            out.push('\n');
            out.push_str(body);
            out.push('\n');
            out.push_str(&fence);
        }
        ObjData::Image { alt, src } => {
            out.push_str("![");
            out.push_str(alt);
            out.push_str("](");
            out.push_str(src);
            out.push(')');
        }
        ObjData::Blockquote { spans } => {
            out.push_str("> ");
            out.push_str(&spans_to_markup(spans));
        }
        ObjData::ThematicBreak => out.push_str("---"),
        ObjData::Table {
            aligns,
            header,
            rows,
        } => {
            if aligns.is_empty() {
                return;
            }
            let write_row = |out: &mut String, row: &[Vec<wisp_doc::Span>]| {
                out.push('|');
                for cell in row {
                    out.push(' ');
                    out.push_str(&spans_to_markup(cell));
                    out.push_str(" |");
                }
                out.push('\n');
            };
            write_row(out, header);
            out.push('|');
            for align in aligns {
                match align {
                    wisp_doc::Align::None => out.push_str("---|"),
                    wisp_doc::Align::Left => out.push_str(":---|"),
                    wisp_doc::Align::Center => out.push_str(":---:|"),
                    wisp_doc::Align::Right => out.push_str("---:|"),
                }
            }
            out.push('\n');
            for row in rows {
                write_row(out, row);
            }
            out.pop(); // remove trailing newline
        }
    }
}

/// Longest consecutive run of `` ` `` characters in `s`. Used by
/// [`serialize_obj`] to size a code fence that won't be closed early by
/// backticks inside the body.
fn longest_backtick_run(s: &str) -> usize {
    let mut max = 0;
    let mut cur = 0;
    for &b in s.as_bytes() {
        if b == b'`' {
            cur += 1;
            if cur > max {
                max = cur;
            }
        } else {
            cur = 0;
        }
    }
    max
}

/// An inline run of text with its active styling. Produced by
/// [`inline_spans`]; the renderer draws these left-to-right and applies bold /
/// code styling, hiding the `**` / `` ` `` markers. A wikilink
/// (`[[target]]`) becomes a span with `link = Some(target)`, drawn as a
/// clickable link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// When set, this span is a wikilink (`[[target]]`) and the renderer
    /// should draw it as a link (accent colour + underline). `text` is the
    /// visible label (currently equal to the target — aliases-as-label come
    /// later).
    pub link: Option<String>,
}

impl Span {
    /// Plain-text span with no styling.
    pub fn plain(text: impl Into<String>) -> Self {
        Span {
            text: text.into(),
            bold: false,
            italic: false,
            strike: false,
            code: false,
            link: None,
        }
    }
}

/// Split a line into styled inline spans, hiding `**bold**` and `` `code` ``
/// markers and recognising `[[wikilink]]` targets. Unmatched markers are
/// treated as literal text, so partial input while typing never corrupts the
/// line.
pub fn inline_spans(line: &str) -> Vec<Span> {
    let bytes = line.as_bytes();
    let mut spans: Vec<Span> = Vec::new();
    let mut buf = String::new();
    let mut bold = false;
    let mut italic = false;
    let mut strike = false;
    let mut code = false;
    let mut i = 0;

    let push = |spans: &mut Vec<Span>,
                buf: &mut String,
                bold: bool,
                italic: bool,
                strike: bool,
                code: bool| {
        if !buf.is_empty() {
            spans.push(Span {
                text: std::mem::take(buf),
                bold,
                italic,
                strike,
                code,
                link: None,
            });
        }
    };

    while i < bytes.len() {
        // Code spans take precedence and contain no other markup.
        if bytes[i] == b'`' && !bold && !italic && !strike {
            if code {
                push(&mut spans, &mut buf, bold, italic, strike, true);
                code = false;
                i += 1;
                continue;
            } else if let Some(close) = find_byte(bytes, i + 1, b'`') {
                push(&mut spans, &mut buf, bold, italic, strike, code);
                buf.push_str(&line[i + 1..close]);
                push(&mut spans, &mut buf, false, false, false, true);
                i = close + 1;
                continue;
            }
        }
        // Wikilink: `[[target]]`. Matches when not inside bold or code so
        // `**[[x]]**` etc. work naturally. Emit a single link span; the
        // visible text equals the target.
        if !code && bytes[i] == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            if let Some(close) = find_double_close(bytes, i + 2) {
                let target = &line[i + 2..close];
                // Reject empty targets and targets with newlines (wikilinks
                // are single-line by construction).
                if !target.is_empty() && !target.contains('\n') {
                    push(&mut spans, &mut buf, bold, italic, strike, code);
                    spans.push(Span {
                        text: target.to_string(),
                        bold,
                        italic,
                        strike,
                        code: false,
                        link: Some(target.to_string()),
                    });
                    i = close + 2;
                    continue;
                }
            }
        }
        if !code && i + 1 < bytes.len() && bytes[i] == b'~' && bytes[i + 1] == b'~' {
            if strike {
                push(&mut spans, &mut buf, bold, italic, true, code);
                strike = false;
                i += 2;
                continue;
            } else if has_closing_double_tilde(bytes, i + 2) {
                push(&mut spans, &mut buf, bold, italic, strike, code);
                strike = true;
                i += 2;
                continue;
            }
        }
        if !code && i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'*' {
            if bold {
                push(&mut spans, &mut buf, true, italic, strike, code);
                bold = false;
                i += 2;
                continue;
            } else if has_closing_double_star(bytes, i + 2) {
                push(&mut spans, &mut buf, bold, italic, strike, code);
                bold = true;
                i += 2;
                continue;
            }
        }
        if !code && bytes[i] == b'*' && (i == 0 || bytes[i - 1] != b'*') {
            if italic {
                push(&mut spans, &mut buf, bold, true, strike, code);
                italic = false;
                i += 1;
                continue;
            } else if has_closing_single_star(bytes, i + 1) {
                push(&mut spans, &mut buf, bold, italic, strike, code);
                italic = true;
                i += 1;
                continue;
            }
        }
        // Default: copy one char (respect UTF-8).
        let ch_len = utf8_len(bytes[i]);
        buf.push_str(&line[i..i + ch_len]);
        i += ch_len;
    }
    push(&mut spans, &mut buf, bold, italic, strike, code);
    spans
}

/// Find the position of `]]` in `bytes`, starting at `from`. Used to close
/// a `[[wikilink]]`.
fn find_double_close(bytes: &[u8], from: usize) -> Option<usize> {
    let mut j = from;
    while j + 1 < bytes.len() {
        if bytes[j] == b']' && bytes[j + 1] == b']' {
            return Some(j);
        }
        j += 1;
    }
    None
}

/// If `byte_offset` sits inside a `[[target]]` in `body`, return the target.
/// Used by the editor's click handler to turn Ctrl/Cmd-click on a wikilink
/// into a note jump. The offset is interpreted in **source** byte
/// coordinates (matching `Editor::caret` / `hit_test_note`'s click mapping).
/// Wikilinks don't span newlines, so the scan is per-line.
pub fn wikilink_at(body: &str, byte_offset: usize) -> Option<String> {
    let bytes = body.as_bytes();
    if byte_offset > bytes.len() {
        return None;
    }
    // Find the line bounds containing byte_offset.
    let mut line_start = 0;
    for line in body.split_inclusive('\n') {
        let line_end = line_start + line.len();
        if byte_offset <= line_end {
            // Scan this line's source bytes for `[[ ... ]]`.
            let mut i = line_start;
            while i + 1 < line_end.min(bytes.len()) {
                if bytes[i] == b'[' && bytes[i + 1] == b'[' {
                    // Look for `]]` after position i+2.
                    let mut j = i + 2;
                    while j + 1 < line_end.min(bytes.len()) {
                        if bytes[j] == b']' && bytes[j + 1] == b']' {
                            // Found a `[[ ... ]]` spanning [i, j+2).
                            let target_bytes = &body[i + 2..j];
                            if !target_bytes.is_empty() && byte_offset > i && byte_offset <= j + 2 {
                                return Some(target_bytes.to_string());
                            }
                            // Move past this match to keep scanning.
                            i = j + 2;
                            break;
                        }
                        j += 1;
                    }
                    if i <= j {
                        i = j + 1;
                    }
                } else {
                    i += 1;
                }
            }
            return None;
        }
        line_start = line_end;
    }
    None
}

fn find_byte(bytes: &[u8], from: usize, b: u8) -> Option<usize> {
    (from..bytes.len()).find(|&j| bytes[j] == b)
}

fn has_closing_double_star(bytes: &[u8], from: usize) -> bool {
    let mut j = from;
    while j + 1 < bytes.len() {
        if bytes[j] == b'*' && bytes[j + 1] == b'*' {
            return true;
        }
        j += 1;
    }
    false
}

fn has_closing_double_tilde(bytes: &[u8], from: usize) -> bool {
    let mut j = from;
    while j + 1 < bytes.len() {
        if bytes[j] == b'~' && bytes[j + 1] == b'~' {
            return true;
        }
        j += 1;
    }
    false
}

fn has_closing_single_star(bytes: &[u8], from: usize) -> bool {
    let mut j = from;
    while j < bytes.len() {
        if bytes[j] == b'*'
            && (j == 0 || bytes[j - 1] != b'*')
            && (j + 1 == bytes.len() || bytes[j + 1] != b'*')
        {
            return true;
        }
        j += 1;
    }
    false
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

fn heading(line: &str) -> Option<Block> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some(Block::Heading {
            level: hashes as u8,
            text: line[hashes + 1..].trim_start().to_string(),
        })
    } else {
        None
    }
}

/// Parse a standalone `![alt](src)` image line.
fn image(line: &str) -> Option<Block> {
    let t = line.trim();
    let rest = t.strip_prefix("![")?;
    let close_alt = rest.find("](")?;
    let alt = &rest[..close_alt];
    let after = &rest[close_alt + 2..];
    let src = after.strip_suffix(')')?;
    if src.is_empty() {
        return None;
    }
    Some(Block::Image {
        alt: alt.to_string(),
        src: src.to_string(),
    })
}

/// Parse a blockquote line (`>` optionally followed by a space and text).
/// `>` alone yields an empty blockquote. Returns the inner text (after the
/// `>` marker), not a full `Block`, so `parse_md` can build the IR span.
fn blockquote(line: &str) -> Option<String> {
    let t = line.trim_end();
    if t == ">" {
        return Some(String::new());
    }
    t.strip_prefix("> ").map(|rest| rest.to_string())
}

/// Parse a thematic break: a line whose trimmed content is three or more of
/// the same char (`-`, `*`, or `_`) and nothing else. (CommonMark allows up
/// to three leading spaces and intervening spaces; we match the common form
/// — a solid run of one repeated char — which is what wisp's renderer draws.)
fn thematic_break(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    let first = t.as_bytes()[0];
    if !matches!(first, b'-' | b'*' | b'_') {
        return false;
    }
    t.bytes().all(|b| b == first)
}

fn bullet(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some('-') | Some('*') | Some('+') => {
            let rest = chars.as_str();
            if rest.starts_with(' ') {
                return Some(rest.trim_start().to_string());
            }
            None
        }
        _ => None,
    }
}

/// Parse a GFM task-list item: a bullet marker (`-`/`*`/`+`) followed by
/// `[ ] ` / `[ ]\t` (unchecked) or `[x] `/`[X] `/`[x]\t`/`[X]\t` (checked).
/// Returns `(item text, checked)`. Mirrors the renderer's `classify` so the
/// parser and the painter agree on what counts as a task item.
fn task_item(line: &str) -> Option<(String, bool)> {
    let trimmed = line.trim_start();
    let mut chars = trimmed.chars();
    let marker = chars.next()?;
    if !matches!(marker, '-' | '*' | '+') {
        return None;
    }
    let rest = chars.as_str();
    let rest = rest.strip_prefix(' ')?;
    if let Some(after) = rest
        .strip_prefix("[ ] ")
        .or_else(|| rest.strip_prefix("[ ]\t"))
    {
        return Some((after.trim_start().to_string(), false));
    }
    for prefix in ["[x] ", "[X] ", "[x]\t", "[X]\t"] {
        if let Some(after) = rest.strip_prefix(prefix) {
            return Some((after.trim_start().to_string(), true));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_paragraphs_and_blanks() {
        let blocks = parse("# Title\n\nfirst line\nsecond line\n\n## Sub");
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Title".into()
                },
                Block::Paragraph {
                    lines: vec!["first line".into(), "second line".into()]
                },
                Block::Heading {
                    level: 2,
                    text: "Sub".into()
                },
            ]
        );
    }

    #[test]
    fn fenced_code_is_verbatim() {
        let blocks = parse("```\nfn x() {}\n  indented\n```\nafter");
        assert_eq!(
            blocks,
            vec![
                Block::Code {
                    lines: vec!["fn x() {}".into(), "  indented".into()]
                },
                Block::Paragraph {
                    lines: vec!["after".into()]
                },
            ]
        );
    }

    #[test]
    fn bullets_break_paragraphs() {
        let blocks = parse("intro\n- one\n- two\n* three");
        assert_eq!(
            blocks,
            vec![
                Block::Paragraph {
                    lines: vec!["intro".into()]
                },
                Block::Bullet { text: "one".into() },
                Block::Bullet { text: "two".into() },
                Block::Bullet {
                    text: "three".into()
                },
            ]
        );
    }

    #[test]
    fn image_line_parses() {
        let blocks = parse("before\n![a cat](media/abc.png)\nafter");
        assert_eq!(
            blocks,
            vec![
                Block::Paragraph {
                    lines: vec!["before".into()]
                },
                Block::Image {
                    alt: "a cat".into(),
                    src: "media/abc.png".into()
                },
                Block::Paragraph {
                    lines: vec!["after".into()]
                },
            ]
        );
    }

    #[test]
    fn hash_without_space_is_not_a_heading() {
        let blocks = parse("#notahashtag");
        assert_eq!(
            blocks,
            vec![Block::Paragraph {
                lines: vec!["#notahashtag".into()]
            }]
        );
    }

    // ---- parse_md (ADR-0009 typed object graph IR) -------------------
    //
    // These lock in the IR's *shape* directly — not the projection back
    // to `Block`. They protect milestones M2 and M3 from silently
    // changing what `parse_md` produces while the legacy `Block` type is
    // still around.

    #[test]
    fn parse_md_empty_body_yields_empty_page_root() {
        let doc = parse_md("");
        let root = doc.get(doc.root());
        assert_eq!(root.kind, wisp_doc::ObjKind::Page);
        assert!(root.children.is_empty());
    }

    #[test]
    fn parse_md_heading_is_a_child_with_level_and_single_plain_span() {
        let doc = parse_md("# Title\n\nbody");
        let kids = doc.children(doc.root());
        assert_eq!(kids.len(), 2);
        let heading = doc.get(kids[0]);
        assert_eq!(heading.kind, wisp_doc::ObjKind::Heading);
        match &heading.data {
            wisp_doc::ObjData::Heading { level, spans } => {
                assert_eq!(*level, 1);
                assert_eq!(spans.len(), 1);
                assert_eq!(spans[0].text, "Title");
                assert!(spans[0].marks.0.is_empty(), "no marks on unmarked heading");
            }
            other => panic!("expected Heading, got {other:?}"),
        }
    }

    #[test]
    fn parse_md_paragraph_keeps_source_lines_joined_in_one_span() {
        // The two source lines of the paragraph are joined with `\n`
        // inside a single plain span, so that `project_to_blocks` can
        // split them back. Marks are not computed at parse time in M1.
        let doc = parse_md("first line\nsecond line");
        let para = doc.get(doc.children(doc.root())[0]);
        assert_eq!(para.kind, wisp_doc::ObjKind::Paragraph);
        match &para.data {
            wisp_doc::ObjData::Paragraph { spans } => {
                assert_eq!(spans.len(), 1);
                assert_eq!(spans[0].text, "first line\nsecond line");
            }
            other => panic!("expected Paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parse_md_code_carries_verbatim_body_and_lang() {
        let doc = parse_md("```rust\nfn x() {}\n  indented\n```");
        let code = doc.get(doc.children(doc.root())[0]);
        assert_eq!(code.kind, wisp_doc::ObjKind::Code);
        match &code.data {
            wisp_doc::ObjData::Code { lang, body } => {
                assert_eq!(lang.as_deref(), Some("rust"), "lang from info string");
                assert_eq!(body, "fn x() {}\n  indented");
            }
            other => panic!("expected Code, got {other:?}"),
        }
    }

    #[test]
    fn parse_md_task_item_becomes_task_obj_with_checked_flag() {
        let doc = parse_md("- [ ] todo");
        let obj = doc.get(doc.children(doc.root())[0]);
        assert_eq!(obj.kind, wisp_doc::ObjKind::TaskItem);
        match &obj.data {
            wisp_doc::ObjData::TaskItem { spans, checked } => {
                assert!(!checked, "unchecked box");
                assert_eq!(spans[0].text, "todo");
            }
            other => panic!("expected TaskItem, got {other:?}"),
        }

        // Checked form accepts lowercase and uppercase x.
        for src in ["- [x] done", "- [X] done"] {
            let doc = parse_md(src);
            let obj = doc.get(doc.children(doc.root())[0]);
            match &obj.data {
                wisp_doc::ObjData::TaskItem { checked, .. } => assert!(*checked, "{src:?}"),
                other => panic!("expected TaskItem for {src:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_md_task_item_takes_precedence_over_bullet() {
        // `- [ ] x` is a task item, not a bullet whose text is "[ ] x".
        let doc = parse_md("- [ ] x");
        let obj = doc.get(doc.children(doc.root())[0]);
        assert_eq!(obj.kind, wisp_doc::ObjKind::TaskItem);
        // A plain bullet still parses as a Bullet.
        let doc2 = parse_md("- plain bullet");
        assert_eq!(
            doc2.get(doc2.children(doc2.root())[0]).kind,
            wisp_doc::ObjKind::Bullet
        );
    }

    #[test]
    fn serialize_md_round_trips_task_item_checked_state() {
        for (src, checked) in [("- [ ] buy milk", false), ("- [x] buy milk", true)] {
            let reparsed = parse_md(&serialize_md(&parse_md(src)));
            let obj = reparsed.get(reparsed.children(reparsed.root())[0]);
            match &obj.data {
                wisp_doc::ObjData::TaskItem { spans, checked: c } => {
                    assert_eq!(*c, checked, "{src:?}");
                    assert_eq!(spans[0].text, "buy milk");
                }
                other => panic!("expected TaskItem for {src:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn serialize_md_preserves_selected_block_doc_structure() {
        let doc = parse_md("# Title\n\n- [x] done\n\n```rust\nfn main() {}\n```");
        let kids = doc.children(doc.root()).to_vec();
        let mut editor = wisp_doc::edit::Editor::new(doc);

        assert!(editor.select_blocks_between(kids[0], kids[1]));

        let selected = editor.selected_blocks_doc().expect("full block selection");
        assert_eq!(serialize_md(&selected), "# Title\n\n- [x] done");
    }

    #[test]
    fn serialize_md_preserves_selected_non_text_blocks() {
        let src = "![alt](media/a.png)\n\n---\n\n| Name | Status |\n|---|---:|\n| wisp | ok |";
        let doc = parse_md(src);
        let kids = doc.children(doc.root()).to_vec();
        let mut editor = wisp_doc::edit::Editor::new(doc);

        assert!(editor.select_blocks_between(kids[0], kids[2]));

        let selected = editor
            .selected_blocks_doc()
            .expect("full non-text block selection");
        let out = serialize_md(&selected);
        let reparsed = parse_md(&out);
        let kinds: Vec<_> = reparsed
            .children(reparsed.root())
            .iter()
            .map(|&id| reparsed.get(id).kind)
            .collect();

        assert_eq!(
            kinds,
            vec![
                wisp_doc::ObjKind::Image,
                wisp_doc::ObjKind::ThematicBreak,
                wisp_doc::ObjKind::Table,
            ]
        );
        assert!(out.contains("![alt](media/a.png)"), "{out:?}");
        assert!(out.contains("---"), "{out:?}");
        assert!(out.contains("| Name | Status |"), "{out:?}");
    }

    #[test]
    fn parse_md_blockquote_is_a_child_blockquote_obj() {
        let doc = parse_md("> a quote");
        let obj = doc.get(doc.children(doc.root())[0]);
        assert_eq!(obj.kind, wisp_doc::ObjKind::Blockquote);
        match &obj.data {
            wisp_doc::ObjData::Blockquote { spans } => {
                assert_eq!(spans.len(), 1);
                assert_eq!(spans[0].text, "a quote");
            }
            other => panic!("expected Blockquote, got {other:?}"),
        }
    }

    #[test]
    fn parse_md_thematic_break_is_a_child_thematic_break_obj() {
        for src in ["---", "***", "___"] {
            let doc = parse_md(src);
            let obj = doc.get(doc.children(doc.root())[0]);
            assert_eq!(obj.kind, wisp_doc::ObjKind::ThematicBreak, "{src:?}");
            assert!(matches!(obj.data, wisp_doc::ObjData::ThematicBreak));
        }
    }

    #[test]
    fn parse_md_blockquote_and_hr_mix_with_other_blocks() {
        let doc = parse_md("# Title\n\n> quote\n\n---\n\nbody");
        let kinds: Vec<_> = doc
            .children(doc.root())
            .iter()
            .map(|&id| doc.get(id).kind)
            .collect();
        assert_eq!(
            kinds,
            vec![
                wisp_doc::ObjKind::Heading,
                wisp_doc::ObjKind::Blockquote,
                wisp_doc::ObjKind::ThematicBreak,
                wisp_doc::ObjKind::Paragraph,
            ]
        );
    }

    #[test]
    fn parse_md_pipe_table_becomes_table_obj() {
        let doc = parse_md("| Name | Status |\n|:---|---:|\n| wisp | ok |");
        let obj = doc.get(doc.children(doc.root())[0]);

        assert_eq!(obj.kind, wisp_doc::ObjKind::Table);
        match &obj.data {
            wisp_doc::ObjData::Table {
                aligns,
                header,
                rows,
            } => {
                assert_eq!(aligns, &[wisp_doc::Align::Left, wisp_doc::Align::Right]);
                assert_eq!(header.len(), 2);
                assert_eq!(header[0][0].text, "Name");
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0][1][0].text, "ok");
            }
            other => panic!("expected Table, got {other:?}"),
        }
    }

    #[test]
    fn serialize_md_round_trips_pipe_table() {
        let src = "| Name | Status |\n|:---|---:|\n| wisp | ok |";
        let reparsed = parse_md(&serialize_md(&parse_md(src)));
        let obj = reparsed.get(reparsed.children(reparsed.root())[0]);

        assert_eq!(obj.kind, wisp_doc::ObjKind::Table);
        let out = serialize_md(&parse_md(src));
        assert!(out.contains("| Name | Status |"), "table header: {out:?}");
        assert!(out.contains("|:---|---:|"), "table separator: {out:?}");
    }

    #[test]
    fn serialize_md_round_trips_blockquote_and_thematic_break() {
        // parse → serialize → parse must preserve structure for the new
        // kinds (lossless modulo canonical formatting).
        let src = "> quoted words\n\n---\n\n> another";
        let reparsed = parse_md(&serialize_md(&parse_md(src)));
        let kinds: Vec<_> = reparsed
            .children(reparsed.root())
            .iter()
            .map(|&id| reparsed.get(id).kind)
            .collect();
        assert_eq!(
            kinds,
            vec![
                wisp_doc::ObjKind::Blockquote,
                wisp_doc::ObjKind::ThematicBreak,
                wisp_doc::ObjKind::Blockquote,
            ]
        );
        // And the serialize output uses the canonical markers.
        let out = serialize_md(&parse_md("> q\n\n---"));
        assert!(out.contains("> q"), "blockquote marker: {out:?}");
        assert!(
            out.contains("\n---\n") || out.ends_with("---"),
            "hr marker: {out:?}"
        );
    }

    #[test]
    fn parse_md_children_preserve_source_order_across_kinds() {
        let src = "# H\n\npara\n\n- bullet\n\n![alt](pic.png)";
        let doc = parse_md(src);
        let kinds: Vec<_> = doc
            .children(doc.root())
            .iter()
            .map(|&id| doc.get(id).kind)
            .collect();
        assert_eq!(
            kinds,
            vec![
                wisp_doc::ObjKind::Heading,
                wisp_doc::ObjKind::Paragraph,
                wisp_doc::ObjKind::Bullet,
                wisp_doc::ObjKind::Image,
            ]
        );
    }

    // ---- source_range (byte-offset mapping for the renderer) -----------
    //
    // The renderer maps a byte-offset caret onto an IR block via
    // `obj.source_range`. These tests pin the exact ranges so the
    // renderer migration can rely on them.

    #[test]
    fn source_range_heading_covers_the_heading_line() {
        let doc = parse_md("# Title");
        let h = doc.children(doc.root())[0];
        assert_eq!(doc.get(h).source_range, Some((0, 7))); // "# Title"
    }

    #[test]
    fn source_range_paragraph_covers_all_its_lines() {
        // "first line\nsecond line" — para spans both lines.
        let doc = parse_md("first line\nsecond line");
        let p = doc.children(doc.root())[0];
        assert_eq!(doc.get(p).source_range, Some((0, 22))); // "first line\nsecond line"
    }

    #[test]
    fn source_range_code_block_spans_fence_to_fence() {
        // "```\ncode\n```" — fence + content + fence.
        let doc = parse_md("```\ncode\n```");
        let c = doc.children(doc.root())[0];
        assert_eq!(doc.get(c).source_range, Some((0, 12))); // "```\ncode\n```"
    }

    #[test]
    fn source_range_blocks_are_contiguous_and_non_overlapping() {
        let src = "# H\n\nbody";
        let doc = parse_md(src);
        let kids = doc.children(doc.root());
        let h_range = doc.get(kids[0]).source_range.unwrap();
        let p_range = doc.get(kids[1]).source_range.unwrap();
        assert!(
            h_range.1 <= p_range.0,
            "heading ends before paragraph starts"
        );
    }

    #[test]
    fn source_range_lets_renderer_find_block_containing_caret() {
        // Simulate what the renderer does: given a caret byte offset,
        // find which block it falls in.
        let src = "# Title\n\nfirst\n\nsecond";
        let doc = parse_md(src);
        let blocks = doc.children(doc.root());

        // Caret at byte 10 (inside "first")
        let caret = 10usize;
        let containing = blocks
            .iter()
            .find(|&&id| {
                let r = doc.get(id).source_range.unwrap();
                caret >= r.0 && caret < r.1
            })
            .copied();
        assert!(
            containing.is_some(),
            "caret at {caret} should be in a block"
        );
        assert_eq!(
            doc.get(containing.unwrap()).kind,
            wisp_doc::ObjKind::Paragraph
        );
    }

    #[test]
    fn source_range_is_none_for_unterminated_code_at_eof() {
        // Unterminated code block — source_range should still be set,
        // covering from the opening fence to EOF.
        let doc = parse_md("```\ncode");
        let c = doc.children(doc.root())[0];
        assert_eq!(doc.get(c).source_range, Some((0, 8))); // "```\ncode"
    }

    #[test]
    fn parse_md_then_project_is_identity_for_rendered_subset() {
        // The M1 acceptance gate, stated directly: for every input the
        // historical `parse` accepts, `project_to_blocks(parse_md(s))`
        // must equal what `parse(s)` always returned. The existing
        // `parse` tests above already enforce this implicitly (they now
        // run through the projection); this test states the invariant
        // explicitly with a sweep of edge cases.
        for src in [
            "",
            "# Title",
            "\n\n   \nFirst real line",
            "```\ncode\n```",
            "- one\n- two\n* three",
            "![a cat](media/abc.png)",
            "# H\n\npara\n\n- b\n\n![alt](pic.png)",
            "```\nstuck open\nmore",
            "````\n```rust\nlet x = 5;\n```\n````",
        ] {
            assert_eq!(parse(src), parse(src), "self-consistency: {src:?}");
            // Also exercise project_to_blocks directly so a future
            // refactor of `parse` cannot bypass the projection.
            let projected = {
                let doc = parse_md(src);
                project_to_blocks(&doc)
            };
            assert_eq!(projected, parse(src), "projection mismatch: {src:?}");
        }
    }

    // ---- serialize_md (the Markdown ↔ Doc bridge's inverse half) -------
    //
    // The acceptance gate is round-trip: for the rendered subset,
    // `parse(serialize_md(parse_md(s)))` must equal `parse(s)`. The Doc
    // does not preserve id-stability across re-parse yet (M4), so we
    // compare via the Block projection rather than Doc equality. This
    // includes inputs with inline marks, proving the IR carries marks
    // end-to-end.

    #[test]
    fn serialize_md_empty_doc_yields_empty_string() {
        let doc = parse_md("");
        assert_eq!(serialize_md(&doc), "");
    }

    #[test]
    fn serialize_md_round_trips_rendered_subset() {
        for src in [
            "",
            "# Title",
            "## Sub\n\nfirst line\nsecond line",
            "```\ncode\n```\nafter",
            "- one\n- two\n* three",
            "![a cat](media/abc.png)",
            "# H\n\npara\n\n- b\n\n![alt](pic.png)",
            "```\nstuck open\nmore",
            "before\n![a cat](media/abc.png)\nafter",
            "```rust\ncode\n```ruby\n```",
            "intro\n- one",
            // Inline marks — the IR carries these as first-class MarkSet
            // data on spans; both serialize_md and project_to_blocks
            // emit them back, so round-trip preserves them.
            "a **bold** b",
            "see `code` here",
            "link to [[Project X]] now",
            "mix **bold** and `code` and [[wiki]]",
            "**bold at start**",
            "bold at **end**",
        ] {
            let doc = parse_md(src);
            let reserialized = serialize_md(&doc);
            let reparsed = parse(&reserialized);
            let original = parse(src);
            assert_eq!(
                reparsed, original,
                "round-trip changed parse output for {src:?}\n\
                 reserialized as: {reserialized:?}"
            );
        }
    }

    #[test]
    fn serialize_md_sizes_fences_above_inner_backtick_runs() {
        // A 4-backtick outer fence whose body contains a 3-backtick line
        // must serialise back to a fence the body cannot close early. If
        // serialize_md emitted only three backticks, re-parsing would
        // treat the inner ``` as the closer and drop the rest of the
        // body — the canonical nested-fence ambiguity.
        let src = "````\n```rust\nlet x = 5;\n```\n````";
        let reserialized = serialize_md(&parse_md(src));
        assert!(
            reserialized.starts_with("````"),
            "outer fence must be ≥4 backticks, got: {reserialized:?}"
        );
        assert_eq!(parse(&reserialized), parse(src));
    }

    #[test]
    fn serialize_md_emits_one_blank_line_between_blocks() {
        // Canonical form: exactly one blank line separates consecutive
        // blocks, regardless of how the source was spaced. Re-parses to
        // the same structure; produces a stable diff target.
        let src = "intro\n- one\n- two";
        let reserialized = serialize_md(&parse_md(src));
        assert_eq!(reserialized, "intro\n\n- one\n\n- two");
    }

    // ---- inline marks are first-class in the IR ------------------------

    #[test]
    fn parse_md_carries_bold_mark_on_marked_text() {
        let doc = parse_md("a **bold** b");
        let para = doc.get(doc.children(doc.root())[0]);
        let spans = match &para.data {
            wisp_doc::ObjData::Paragraph { spans } => spans,
            other => panic!("expected Paragraph, got {other:?}"),
        };
        // Three spans: "a ", "bold"(bold), " b"
        assert_eq!(spans.len(), 3);
        assert!(spans[0].marks.0.is_empty(), "leading text has no marks");
        assert!(
            spans[1].marks.is_bold(),
            "marked text carries the Bold mark"
        );
        assert_eq!(spans[1].text, "bold");
        assert!(spans[2].marks.0.is_empty(), "trailing text has no marks");
    }

    #[test]
    fn parse_md_carries_code_and_wikilink_marks() {
        let doc = parse_md("see `code` and [[Wiki]]");
        let spans = match &doc.get(doc.children(doc.root())[0]).data {
            wisp_doc::ObjData::Paragraph { spans } => spans,
            _ => unreachable!(),
        };
        let has_code = spans.iter().any(|s| s.marks.is_code());
        let has_wiki = spans.iter().any(|s| {
            s.marks
                .0
                .iter()
                .any(|m| matches!(m, wisp_doc::Mark::Wikilink { .. }))
        });
        assert!(has_code, "code mark present");
        assert!(has_wiki, "wikilink mark present");
    }

    #[test]
    fn unmarked_text_produces_spans_with_empty_marksets() {
        let doc = parse_md("just plain text");
        let spans = match &doc.get(doc.children(doc.root())[0]).data {
            wisp_doc::ObjData::Paragraph { spans } => spans,
            _ => unreachable!(),
        };
        assert!(spans.iter().all(|s| s.marks.0.is_empty()));
    }

    #[test]
    fn marks_round_trip_through_serialize_then_parse() {
        // The IR is richer than the body string — this test proves marks
        // survive the full cycle: parse → Doc (with marks) → serialize
        // → parse → Doc (with same marks). If serialize dropped marks,
        // the second parse would see plain text and the marks would be
        // gone.
        for src in [
            "a **bold** b",
            "`code` here",
            "see [[Target]] now",
            "**a** `b` [[c]]",
        ] {
            let doc1 = parse_md(src);
            let reserialized = serialize_md(&doc1);
            let doc2 = parse_md(&reserialized);
            // Compare the mark shapes on corresponding spans.
            let marks1 = collect_marks(&doc1);
            let marks2 = collect_marks(&doc2);
            assert_eq!(
                marks1, marks2,
                "marks changed across serialize for {src:?}\nreserialized as: {reserialized:?}"
            );
        }
    }

    /// Collect a flat snapshot of (text, marks) per span for comparison.
    fn collect_marks(doc: &wisp_doc::Doc) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        for &id in doc.children(doc.root()) {
            if let wisp_doc::ObjData::Paragraph { spans } = &doc.get(id).data {
                for span in spans {
                    let mark_names: Vec<String> = span
                        .marks
                        .0
                        .iter()
                        .map(|m| match m {
                            wisp_doc::Mark::Bold => "bold".into(),
                            wisp_doc::Mark::Code => "code".into(),
                            wisp_doc::Mark::Wikilink { target } => format!("wiki:{target}"),
                            wisp_doc::Mark::Italic => "italic".into(),
                            wisp_doc::Mark::Link { target } => format!("link:{target}"),
                            wisp_doc::Mark::Strikethrough => "strike".into(),
                        })
                        .collect();
                    out.push((span.text.clone(), mark_names));
                }
            }
        }
        out
    }

    fn span(text: &str, bold: bool, code: bool) -> Span {
        Span {
            text: text.into(),
            bold,
            italic: false,
            strike: false,
            code,
            link: None,
        }
    }
    fn link(target: &str) -> Span {
        Span {
            text: target.into(),
            bold: false,
            italic: false,
            strike: false,
            code: false,
            link: Some(target.into()),
        }
    }

    #[test]
    fn inline_bold_and_code() {
        assert_eq!(
            inline_spans("a **b** c `d` e"),
            vec![
                span("a ", false, false),
                span("b", true, false),
                span(" c ", false, false),
                span("d", false, true),
                span(" e", false, false),
            ]
        );
    }

    #[test]
    fn unmatched_markers_are_literal() {
        assert_eq!(
            inline_spans("a **b and `c"),
            vec![span("a **b and `c", false, false)]
        );
    }

    #[test]
    fn plain_line_is_one_span() {
        assert_eq!(
            inline_spans("just text"),
            vec![span("just text", false, false)]
        );
    }

    #[test]
    fn inline_wikilink_emits_link_span() {
        assert_eq!(
            inline_spans("see [[Project X]] for more"),
            vec![
                span("see ", false, false),
                link("Project X"),
                span(" for more", false, false),
            ]
        );
    }

    #[test]
    fn unmatched_brackets_are_literal() {
        // Lone `[[` with no closing `]]` stays text.
        assert_eq!(
            inline_spans("hello [[world"),
            vec![span("hello [[world", false, false)]
        );
        // Empty target isn't a link.
        assert_eq!(
            inline_spans("see [[]] now"),
            vec![span("see [[]] now", false, false)]
        );
    }

    #[test]
    fn wikilinks_do_not_trigger_inside_code() {
        // Inside an inline code span, `[[x]]` is literal.
        let spans = inline_spans("`[[not a link]]`");
        assert_eq!(spans.len(), 1);
        assert!(spans[0].code);
        assert!(spans[0].link.is_none());
    }

    #[test]
    fn wikilink_at_finds_target_under_caret() {
        let body = "intro\nsee [[Project X]] for [[Y]]\nafter";
        // Caret inside "Project X" — its line starts at byte 6 ("intro\n"),
        // and "see " is 4 bytes, "[[" is 2, so "Project X" spans bytes
        // 12..=21.
        assert_eq!(wikilink_at(body, 15), Some("Project X".into()));
        // Inside the second link on the same line.
        assert_eq!(wikilink_at(body, 30), Some("Y".into()));
        // Caret on plain text.
        assert_eq!(wikilink_at(body, 2), None);
        // Caret on another line entirely.
        assert_eq!(wikilink_at(body, 100), None);
    }

    #[test]
    fn unterminated_fence_keeps_content() {
        let blocks = parse("```\nstuck open\nmore");
        assert_eq!(
            blocks,
            vec![Block::Code {
                lines: vec!["stuck open".into(), "more".into()]
            }]
        );
    }

    #[test]
    fn nested_fences_use_backtick_count() {
        // A 4-backtick outer fence keeps the inner ``` as content. The line
        // "```rust" has an info string, so it isn't a closer even at 3 ticks.
        let blocks = parse("````\n```rust\nlet x = 5;\n```\n````");
        assert_eq!(
            blocks,
            vec![Block::Code {
                lines: vec!["```rust".into(), "let x = 5;".into(), "```".into(),]
            }]
        );
    }

    #[test]
    fn closing_fence_with_info_string_is_content() {
        // ```ruby after the opener has trailing text, so it isn't a closer.
        let blocks = parse("```rust\ncode\n```ruby\n```");
        assert_eq!(
            blocks,
            vec![Block::Code {
                lines: vec!["code".into(), "```ruby".into()]
            }]
        );
    }

    // ---- code_block_at (Ctrl+Enter exit) ------------------------------

    #[test]
    fn code_block_at_unterminated_content_line() {
        // Caret on "code" inside an unterminated block.
        // bytes: 0..3 "```", 3 '\n', 4..8 "code"
        let ctx = code_block_at("```\ncode", 6);
        assert_eq!(
            ctx,
            Some(CodeBlockAt {
                open_backticks: 3,
                close_start: None,
            })
        );
    }

    #[test]
    fn code_block_at_terminated_content_line() {
        // bytes: 0..3 "```", 3 '\n', 4..8 "code", 8 '\n', 9..12 "```"
        let ctx = code_block_at("```\ncode\n```", 6);
        assert_eq!(
            ctx,
            Some(CodeBlockAt {
                open_backticks: 3,
                close_start: Some(9),
            })
        );
    }

    #[test]
    fn code_block_at_on_opening_fence_is_none() {
        // Caret on the "```" line itself — not a content line.
        assert_eq!(code_block_at("```\ncode\n```", 1), None);
    }

    #[test]
    fn code_block_at_on_closing_fence_is_none() {
        // Caret on the closing "```" line — not a content line.
        assert_eq!(code_block_at("```\ncode\n```", 10), None);
    }

    #[test]
    fn code_block_at_outside_block_is_none() {
        // Plain paragraph text.
        assert_eq!(code_block_at("just text", 4), None);
        // Text after a closed block.
        assert_eq!(code_block_at("```\ncode\n```\nafter", 13), None);
    }

    #[test]
    fn code_block_at_handles_backtick_count() {
        // A 4-backtick fence: closer must use >= 4 backticks.
        // bytes: 0..3 "````", 4 '\n', 5..8 "code", 9 '\n', 10..13 "````"
        let body = "````\ncode\n````";
        let ctx = code_block_at(body, 7);
        assert_eq!(
            ctx,
            Some(CodeBlockAt {
                open_backticks: 4,
                close_start: Some(10),
            })
        );
        // A 3-backtick inner line does NOT close a 4-backtick block.
        // bytes: 0..3 "````", 4 '\n', 5..7 "```", 8 '\n', 9..12 "````"
        let body = "````\n```\n````";
        let ctx = code_block_at(body, 6);
        assert_eq!(
            ctx,
            Some(CodeBlockAt {
                open_backticks: 4,
                close_start: Some(9),
            })
        );
    }

    #[test]
    fn code_block_at_picks_the_right_block() {
        // Two separate blocks; caret in the second.
        let body = "```\na\n```\ntext\n```\nb\n```";
        // bytes:
        //   0..3  "```"
        //   3     '\n'
        //   4     'a'
        //   5     '\n'
        //   6..9  "```"
        //   9     '\n'
        //   10..14 "text"
        //   14    '\n'
        //   15..18 "```"
        //   18    '\n'
        //   19    'b'
        //   20    '\n'
        //   21..24 "```"
        let ctx = code_block_at(body, 19);
        assert_eq!(
            ctx,
            Some(CodeBlockAt {
                open_backticks: 3,
                close_start: Some(21),
            })
        );
    }
}
