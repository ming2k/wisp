//! The document model: a note's Markdown parsed into a flat sequence of
//! blocks for layout and rendering.
//!
//! This is a pragmatic, line-based parse covering the WYSIWYG subset wisp
//! renders today (headings, paragraphs, bullet items, fenced code). It is not
//! a full CommonMark tree — inline styling (`**bold**`, `code`, links) and
//! nested structure arrive with the editor (M5) and, for export, flux-md. The
//! note's Markdown source stays the source of truth; this is a derived view,
//! cheap to recompute.
//!
//! Soft-wrapping is intentionally *not* done here: flux-text's Layer-0 shapes
//! single runs, so a paragraph keeps its source lines and the renderer draws
//! them as written. Reflow lands when flux-text grows a wrapping layer.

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

/// Parse a note body into blocks.
pub fn parse(body: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let mut code: Vec<String> = Vec::new();
    let mut in_code = false;

    let flush_para = |para: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            blocks.push(Block::Paragraph {
                lines: std::mem::take(para),
            });
        }
    };

    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            if in_code {
                blocks.push(Block::Code {
                    lines: std::mem::take(&mut code),
                });
                in_code = false;
            } else {
                flush_para(&mut para, &mut blocks);
                in_code = true;
            }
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
/// code styling, hiding the `**` / `` ` `` markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub code: bool,
}

/// Split a line into styled inline spans, hiding `**bold**` and `` `code` ``
/// markers. Unmatched markers are treated as literal text, so partial input
/// while typing never corrupts the line.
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
    fn unterminated_fence_keeps_content() {
        let blocks = parse("```\nstuck open\nmore");
        assert_eq!(
            blocks,
            vec![Block::Code {
                lines: vec!["stuck open".into(), "more".into()]
            }]
        );
    }
}
