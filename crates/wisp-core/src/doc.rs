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
    /// A fenced code block (``` … ```), inner lines verbatim.
    Code { lines: Vec<String> },
    /// A standalone image: `![alt](src)` on its own line.
    Image { alt: String, src: String },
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

/// Parse a note body into blocks.
pub fn parse(body: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let mut code: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut open_backticks: usize = 0;

    let flush_para = |para: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            blocks.push(Block::Paragraph {
                lines: std::mem::take(para),
            });
        }
    };

    for line in body.lines() {
        if !in_code {
            if let Some(ticks) = opening_fence(line) {
                flush_para(&mut para, &mut blocks);
                in_code = true;
                open_backticks = ticks;
                continue;
            }
        } else if is_closing_fence(line, open_backticks) {
            blocks.push(Block::Code {
                lines: std::mem::take(&mut code),
            });
            in_code = false;
            open_backticks = 0;
            continue;
        }
        if in_code {
            code.push(line.to_string());
            continue;
        }

        let t = line.trim_end();
        if t.trim().is_empty() {
            flush_para(&mut para, &mut blocks);
            continue;
        }

        if let Some(img) = image(t) {
            flush_para(&mut para, &mut blocks);
            blocks.push(img);
            continue;
        }
        if let Some(h) = heading(t) {
            flush_para(&mut para, &mut blocks);
            blocks.push(h);
            continue;
        }
        if let Some(item) = bullet(t) {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::Bullet { text: item });
            continue;
        }

        para.push(t.to_string());
    }

    // Unterminated fence: keep what we gathered as code rather than dropping it.
    if in_code && !code.is_empty() {
        blocks.push(Block::Code { lines: code });
    } else {
        flush_para(&mut para, &mut blocks);
    }
    blocks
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
    let mut code = false;
    let mut i = 0;

    let push = |spans: &mut Vec<Span>, buf: &mut String, bold: bool, code: bool| {
        if !buf.is_empty() {
            spans.push(Span {
                text: std::mem::take(buf),
                bold,
                code,
                link: None,
            });
        }
    };

    while i < bytes.len() {
        // Code spans take precedence and contain no other markup.
        if bytes[i] == b'`' && !bold {
            if code {
                push(&mut spans, &mut buf, bold, true);
                code = false;
                i += 1;
                continue;
            } else if let Some(close) = find_byte(bytes, i + 1, b'`') {
                push(&mut spans, &mut buf, bold, code);
                buf.push_str(&line[i + 1..close]);
                push(&mut spans, &mut buf, false, true);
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
                    push(&mut spans, &mut buf, bold, code);
                    spans.push(Span {
                        text: target.to_string(),
                        bold,
                        code: false,
                        link: Some(target.to_string()),
                    });
                    i = close + 2;
                    continue;
                }
            }
        }
        if !code && i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'*' {
            if bold {
                push(&mut spans, &mut buf, true, code);
                bold = false;
                i += 2;
                continue;
            } else if has_closing_double_star(bytes, i + 2) {
                push(&mut spans, &mut buf, bold, code);
                bold = true;
                i += 2;
                continue;
            }
        }
        // Default: copy one char (respect UTF-8).
        let ch_len = utf8_len(bytes[i]);
        buf.push_str(&line[i..i + ch_len]);
        i += ch_len;
    }
    push(&mut spans, &mut buf, bold, code);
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

    fn span(text: &str, bold: bool, code: bool) -> Span {
        Span {
            text: text.into(),
            bold,
            code,
            link: None,
        }
    }

    fn link(target: &str) -> Span {
        Span {
            text: target.into(),
            bold: false,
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
