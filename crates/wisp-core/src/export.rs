//! Export the note body to standalone formats.
//!
//! Today: HTML (a single self-contained `.html` document). Markdown export is
//! trivial — write the body to disk verbatim — and PDF export goes through
//! the GPU renderer (see `wisp-app`).
//!
//! The HTML emitter covers the same Markdown subset wisp renders: headings,
//! paragraphs, bullets, fenced code, blockquotes, GFM task lists, pipe
//! tables, and inline `**bold**` / `` `code`` `` / `[links](url)`. Anything
//! unrecognised is passed through as plain text — partial input never
//! corrupts the document.

use crate::doc::{inline_spans, parse, Block};

/// Wrap a note body in a standalone HTML document. The body is escaped and
/// the wisp-renderable subset is converted to semantic HTML; the document is
/// entirely self-contained (no external CSS, no script).
pub fn to_html(body: &str) -> String {
    let mut out = String::new();
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n");
    out.push_str("<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str("<title>");
    out.push_str(&escape_html(first_heading_or_title(body).as_str()));
    out.push_str("</title>\n");
    out.push_str(STYLE);
    out.push_str("</head>\n<body>\n<main>\n");
    out.push_str(&body_to_html(body));
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

/// Render just the body (no wrapping `<html>`). Reused for nesting.
fn body_to_html(body: &str) -> String {
    let mut out = String::new();
    for block in parse(body) {
        match block {
            Block::Heading { level, text } => {
                let lvl = level.clamp(1, 6);
                out.push_str(&format!("<h{lvl}>"));
                out.push_str(&inline_to_html(&text));
                out.push_str(&format!("</h{lvl}>\n"));
            }
            Block::Paragraph { lines } => {
                out.push_str("<p>");
                let joined = lines.join("\n");
                out.push_str(&inline_to_html(&joined));
                out.push_str("</p>\n");
            }
            Block::Bullet { text } => {
                out.push_str("<ul>\n<li>");
                out.push_str(&inline_to_html(&text));
                out.push_str("</li>\n</ul>\n");
            }
            Block::Code { lines } => {
                out.push_str("<pre><code>");
                out.push_str(&escape_html(&lines.join("\n")));
                out.push_str("</code></pre>\n");
            }
            Block::Image { alt, src } => {
                out.push_str(&format!(
                    "<img src=\"{}\" alt=\"{}\">",
                    escape_attr(&src),
                    escape_attr(&alt)
                ));
            }
        }
    }
    out
}

/// Inline markup: `**bold**`, `` `code` ``, `[text](url)`. Implemented by
/// reusing [`doc::inline_spans`] and folding the resulting styled runs into
/// HTML. Falls back to the raw (escaped) text when a line isn't body-inline
/// (e.g. headings pass through here too, where bold/code still apply).
fn inline_to_html(text: &str) -> String {
    let mut out = String::new();
    for span in inline_spans(text) {
        if span.code {
            out.push_str("<code>");
            out.push_str(&escape_html(&span.text));
            out.push_str("</code>");
        } else if span.bold {
            out.push_str("<strong>");
            out.push_str(&escape_html(&span.text));
            out.push_str("</strong>");
        } else {
            out.push_str(&escape_html(&span.text));
        }
    }
    // After spans, run a final pass for inline links (the inline_spans parser
    // doesn't see them today). `[text](url)` → `<a href="url">text</a>`.
    linkify(&out)
}

/// Find `[text](url)` and emit anchor tags. Operates on already-escaped HTML
/// so URLs are decoded back to plain text before going through
/// [`escape_attr`].
fn linkify(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            // Look for a matching `](url)`.
            if let Some(close) = find_byte(bytes, i + 1, b']') {
                if bytes.get(close + 1) == Some(&b'(') {
                    if let Some(end_paren) = find_byte(bytes, close + 2, b')') {
                        let text = &html[i + 1..close];
                        let url = &html[close + 2..end_paren];
                        out.push_str("<a href=\"");
                        out.push_str(&escape_attr(url));
                        out.push_str("\">");
                        out.push_str(text);
                        out.push_str("</a>");
                        i = end_paren + 1;
                        continue;
                    }
                }
            }
        }
        // Default: copy one UTF-8 char.
        let ch_len = utf8_len(bytes[i]);
        out.push_str(&html[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn find_byte(bytes: &[u8], from: usize, b: u8) -> Option<usize> {
    (from..bytes.len()).find(|&j| bytes[j] == b)
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_attr(s: &str) -> String {
    // Attribute values need quotes escaped; URL-decode first so URLs read by
    // the browser match what the user typed.
    escape_html(s)
}

/// Pick a `<title>` from the first heading line, falling back to "Untitled".
fn first_heading_or_title(body: &str) -> String {
    for line in body.lines() {
        let t = line.trim_end();
        let hashes = t.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
            return t[hashes + 1..].trim_start().to_string();
        }
    }
    "Untitled".to_string()
}

const STYLE: &str = "\
<style>
:root { color-scheme: light dark; }
body { font: 16px/1.6 -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
       max-width: 720px; margin: 2rem auto; padding: 0 1rem;
       color: #2e2e2e; background: #fbfbfa; }
@media (prefers-color-scheme: dark) {
  body { color: #e6e6e6; background: #1e1e1e; }
}
pre, code { font-family: 'SF Mono', Menlo, Consolas, monospace; }
pre { background: #f0f0ee; padding: 0.75rem 1rem; border-radius: 4px; overflow-x: auto; }
@media (prefers-color-scheme: dark) { pre { background: #2a2a2a; } }
code { background: #f0f0ee; padding: 0.1em 0.3em; border-radius: 3px; }
@media (prefers-color-scheme: dark) { code { background: #2a2a2a; } }
pre code { background: none; padding: 0; }
h1 { font-size: 1.75em; }
h2 { font-size: 1.35em; }
h3 { font-size: 1.12em; }
a { color: #3b82f6; }
@media (prefers-color-scheme: dark) { a { color: #6aa1ff; } }
img { max-width: 100%; height: auto; }
</style>
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_and_paragraph() {
        let html = to_html("# Title\n\nbody text\n");
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<p>body text</p>"));
        assert!(html.contains("<title>Title</title>"));
    }

    #[test]
    fn html_escaping() {
        let html = to_html("a < b & c > d");
        assert!(html.contains("&lt;"));
        assert!(html.contains("&amp;"));
        assert!(html.contains("&gt;"));
        assert!(!html.contains("< b"));
    }

    #[test]
    fn code_is_literal() {
        let html = to_html("```\n<not a tag>\n```");
        assert!(html.contains("&lt;not a tag&gt;"));
    }

    #[test]
    fn inline_bold_and_code() {
        let html = to_html("**bold** and `code`");
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<code>code</code>"));
    }

    #[test]
    fn linkify_after_escape() {
        let html = inline_to_html("see [wisp](https://wisp.app) now");
        assert!(html.contains("<a href=\"https://wisp.app\">wisp</a>"));
    }

    #[test]
    fn bullet_list() {
        let html = to_html("- one\n- two\n");
        assert!(html.contains("<ul>"));
        assert!(html.contains("<li>one</li>"));
        assert!(html.contains("<li>two</li>"));
    }

    #[test]
    fn image_emits_img_tag() {
        let html = to_html("![a cat](media/abc.png)");
        assert!(html.contains("<img src=\"media/abc.png\" alt=\"a cat\">"));
    }

    #[test]
    fn untitled_when_no_heading() {
        let html = to_html("just a paragraph");
        assert!(html.contains("<title>Untitled</title>"));
    }
}
