//! Optional syntax highlighting for fenced code blocks, backed by `syntect`
//! with its bundled Sublime Text syntax + theme dumps (no on-disk files, no
//! extra runtime deps). One lazy global powers all code blocks; the theme is
//! picked to match the editor's light/dark mode.

use std::borrow::Cow;
use std::sync::OnceLock;

use syntect::easy::HighlightLines as SynHighlightLines;
use syntect::highlighting::{Color, FontStyle, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};

/// Bundled, lazily-initialized syntect state. Cheap to query after the first
/// call (the dumps are embedded in the binary).
struct Engine {
    ss: SyntaxSet,
    ts: ThemeSet,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| Engine {
        ss: SyntaxSet::load_defaults_newlines(),
        ts: ThemeSet::load_defaults(),
    })
}

/// The syntect theme name paired with each editor mode. The default theme set
/// ships with a handful of curated themes; these match wisp's calm aesthetic.
fn theme_name(dark: bool) -> &'static str {
    if dark {
        "base16-eighties.dark"
    } else {
        "InspiredGitHub"
    }
}

/// State carried across the lines of one code block so multi-line constructs
/// (block comments, triple-quoted strings, etc.) highlight correctly.
pub struct HighlightLines<'a> {
    inner: SynHighlightLines<'a>,
}

/// Begin highlighting a code block whose fence declared `lang` (e.g. `"rust"`).
/// Falls back to plain text if the language is unknown.
pub fn begin(lang: &str, dark: bool) -> HighlightLines<'static> {
    let eng = engine();
    let lang = syntax_alias(lang);
    let syntax: &SyntaxReference = eng
        .ss
        .find_syntax_by_token(lang.as_ref())
        .or_else(|| eng.ss.find_syntax_by_extension(lang.as_ref()))
        .unwrap_or_else(|| eng.ss.find_syntax_plain_text());
    let theme = eng.ts.themes.get(theme_name(dark)).expect("bundled theme");
    HighlightLines {
        inner: SynHighlightLines::new(syntax, theme),
    }
}

fn syntax_alias(lang: &str) -> Cow<'_, str> {
    let lower = lang.trim().to_ascii_lowercase();
    match lower.as_str() {
        "shell" | "sh" | "bash" | "zsh" => Cow::Borrowed("bash"),
        "js" => Cow::Borrowed("javascript"),
        "ts" => Cow::Borrowed("typescript"),
        "py" => Cow::Borrowed("python"),
        "rs" => Cow::Borrowed("rust"),
        _ => Cow::Owned(lower),
    }
}

/// One colored run in a highlighted line.
#[derive(Debug, Clone)]
pub struct Run {
    pub text: String,
    /// `0xRRGGBB` foreground colour, or `None` to inherit the surrounding
    /// style (used for default/uncoloured text so the editor's muted code
    /// colour shows through).
    pub color: Option<u32>,
    pub bold: bool,
    pub italic: bool,
}

impl<'a> HighlightLines<'a> {
    /// Highlight one source line. Returns a list of [`Run`]s whose `text`
    /// concatenates back to `line`.
    pub fn highlight(&mut self, line: &str) -> Vec<Run> {
        let eng = engine();
        // syntect wants a trailing newline; strip the extra run it produces
        // when one is appended.
        let mut line_nl = String::from(line);
        line_nl.push('\n');
        let styled = self.inner.highlight_line(&line_nl, &eng.ss);
        let styled = match styled {
            Ok(v) => v,
            Err(_) => {
                return vec![Run {
                    text: line.to_string(),
                    color: None,
                    bold: false,
                    italic: false,
                }]
            }
        };
        let mut runs: Vec<Run> = Vec::new();
        for (style, text) in styled {
            // Drop the trailing newline syntect added (its text is borrowed
            // from our `line_nl` so we re-slice rather than strip).
            let trimmed = text.strip_suffix('\n').unwrap_or(text);
            if trimmed.is_empty() {
                continue;
            }
            push_run(
                &mut runs,
                trimmed.to_string(),
                color_of(style),
                style.font_style.contains(FontStyle::BOLD),
                style.font_style.contains(FontStyle::ITALIC),
            );
        }
        if runs.is_empty() {
            runs.push(Run {
                text: line.to_string(),
                color: None,
                bold: false,
                italic: false,
            });
        }
        runs
    }
}

fn color_of(style: syntect::highlighting::Style) -> Option<u32> {
    let Color { r, g, b, a } = style.foreground;
    if a == 0 {
        None
    } else {
        Some(((r as u32) << 16) | ((g as u32) << 8) | b as u32)
    }
}

fn push_run(runs: &mut Vec<Run>, text: String, color: Option<u32>, bold: bool, italic: bool) {
    if let Some(last) = runs.last_mut() {
        if last.color == color && last.bold == bold && last.italic == italic {
            last.text.push_str(&text);
            return;
        }
    }
    runs.push(Run {
        text,
        color,
        bold,
        italic,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_keyword_gets_a_color() {
        let mut h = begin("rust", false);
        let runs = h.highlight("fn main() {}");
        let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(joined, "fn main() {}");
        assert!(runs.iter().any(|r| r.color.is_some()));
    }

    #[test]
    fn shell_alias_gets_a_color() {
        let mut h = begin("shell", true);
        let runs = h.highlight("if true; then echo ok; fi");
        let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(joined, "if true; then echo ok; fi");
        assert!(runs.iter().any(|r| r.color.is_some()));
    }

    #[test]
    fn unknown_language_falls_back_to_plain() {
        let mut h = begin("not-a-real-language", true);
        let runs = h.highlight("anything goes");
        let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(joined, "anything goes");
    }
}
