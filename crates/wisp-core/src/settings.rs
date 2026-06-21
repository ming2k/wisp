//! User-facing preferences, persisted in the store's config root.
//!
//! Settings are deliberately tiny and headless (no graphics types), so the
//! model stays unit-testable. They are stored as a plain `key=value` text file
//! under the config root — same philosophy as the notes themselves: portable,
//! greppable, and recoverable. Unknown keys are ignored and missing keys fall
//! back to defaults, so the format is forward- and backward-compatible.
//!
//! Legacy keys are still honoured on load: a pre-theme-mode `dark=true|false`
//! line maps to [`ThemeMode::Dark`] / [`ThemeMode::Light`].

use std::fs;
use std::io;
use std::path::Path;

/// The body text size, in logical pixels, the editor starts at.
pub const DEFAULT_FONT_SIZE: f32 = 17.0;
/// The smallest / largest body text size the UI offers.
pub const MIN_FONT_SIZE: f32 = 12.0;
pub const MAX_FONT_SIZE: f32 = 28.0;

/// Default / bounds for the line-height multiplier applied to every text line.
pub const DEFAULT_LINE_HEIGHT: f32 = 1.5;
pub const MIN_LINE_HEIGHT: f32 = 1.0;
pub const MAX_LINE_HEIGHT: f32 = 2.0;

/// Default / bounds for the maximum editor text-column width, logical pixels.
/// Wide windows cap the column width and keep it near the sidebar; narrower
/// windows use their full width.
pub const DEFAULT_PAGE_WIDTH: f32 = 720.0;
pub const MIN_PAGE_WIDTH: f32 = 480.0;
pub const MAX_PAGE_WIDTH: f32 = 1600.0;

/// Default / bounds for how many spaces the Tab key inserts.
pub const DEFAULT_TAB_WIDTH: f32 = 4.0;
pub const MIN_TAB_WIDTH: f32 = 1.0;
pub const MAX_TAB_WIDTH: f32 = 8.0;

/// How the editor's colour scheme is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Always use the light theme.
    #[default]
    Light,
    /// Always use the dark theme.
    Dark,
    /// Follow the operating system's light/dark preference, falling back to
    /// light when the platform does not report one.
    Auto,
}

impl ThemeMode {
    /// Resolve to a concrete light/dark choice given the system preference
    /// (`Some(true)` = system is dark).
    pub fn resolve(self, system_dark: Option<bool>) -> bool {
        match self {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::Auto => system_dark.unwrap_or(false),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::Auto => "auto",
        }
    }

    fn from_str(s: &str) -> Option<ThemeMode> {
        match s {
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            "auto" => Some(ThemeMode::Auto),
            _ => None,
        }
    }
}

/// Which note wisp opens to on launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartupMode {
    /// Open the most recently edited note (or a blank note if there are none).
    #[default]
    LastNote,
    /// Always open a fresh blank note.
    NewNote,
}

impl StartupMode {
    fn as_str(self) -> &'static str {
        match self {
            StartupMode::LastNote => "last_note",
            StartupMode::NewNote => "new_note",
        }
    }

    fn from_str(s: &str) -> Option<StartupMode> {
        match s {
            "last_note" => Some(StartupMode::LastNote),
            "new_note" => Some(StartupMode::NewNote),
            _ => None,
        }
    }
}

/// Editor typeface family. Mapped to the platform's default sans / serif /
/// mono face at the render seam (wisp-core stays graphics-free).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontFamily {
    /// Sans-serif (the platform default sans).
    #[default]
    Sans,
    /// Serif.
    Serif,
    /// Monospace.
    Mono,
}

impl FontFamily {
    fn as_str(self) -> &'static str {
        match self {
            FontFamily::Sans => "sans",
            FontFamily::Serif => "serif",
            FontFamily::Mono => "mono",
        }
    }

    fn from_str(s: &str) -> Option<FontFamily> {
        match s {
            "sans" => Some(FontFamily::Sans),
            "serif" => Some(FontFamily::Serif),
            "mono" => Some(FontFamily::Mono),
            _ => None,
        }
    }
}

/// Persisted user preferences.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// How the light/dark theme is chosen.
    pub theme: ThemeMode,
    /// Editor body text size, logical pixels (headings scale from this).
    pub font_size: f32,
    /// Editor typeface family.
    pub font_family: FontFamily,
    /// Line-height multiplier applied to every text line.
    pub line_height: f32,
    /// Maximum editor text-column width, logical pixels.
    pub page_width: f32,
    /// How many spaces the Tab key inserts.
    pub tab_width: f32,
    /// Show line numbers beside fenced code blocks.
    pub code_line_numbers: bool,
    /// Render markers for trailing whitespace.
    pub show_invisibles: bool,
    /// Render the entire document as Markdown source (markers, fences,
    /// and image syntax all shown verbatim) instead of the WYSIWYG
    /// "preview" view. Toggled at runtime with `Ctrl+/`.
    pub source_mode: bool,
    /// Auto-pair brackets, quotes, and Markdown emphasis as you type.
    pub auto_pair: bool,
    /// Show the word / character count in the status bar.
    pub show_word_count: bool,
    /// Whether the sidebar starts expanded.
    pub sidebar_expanded: bool,
    /// Which note to open on launch.
    pub startup: StartupMode,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::default(),
            font_size: DEFAULT_FONT_SIZE,
            font_family: FontFamily::default(),
            line_height: DEFAULT_LINE_HEIGHT,
            page_width: DEFAULT_PAGE_WIDTH,
            tab_width: DEFAULT_TAB_WIDTH,
            code_line_numbers: true,
            show_invisibles: false,
            source_mode: false,
            auto_pair: true,
            show_word_count: true,
            sidebar_expanded: true,
            startup: StartupMode::default(),
        }
    }
}

impl Settings {
    /// Resolve the effective light/dark choice given the system preference
    /// (`Some(true)` = system is dark).
    pub fn is_dark(self, system_dark: Option<bool>) -> bool {
        self.theme.resolve(system_dark)
    }

    /// Load settings from `path`, returning defaults if it is missing or
    /// unreadable. Individual malformed lines are skipped.
    pub fn load(path: impl AsRef<Path>) -> Settings {
        let mut s = Settings::default();
        let Ok(text) = fs::read_to_string(path) else {
            return s;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            match key {
                "theme" => {
                    if let Some(m) = ThemeMode::from_str(value) {
                        s.theme = m;
                    }
                }
                // Legacy pre-theme-mode key: map onto ThemeMode.
                "dark" => {
                    if let Some(true) = parse_bool(value) {
                        s.theme = ThemeMode::Dark;
                    } else if let Some(false) = parse_bool(value) {
                        s.theme = ThemeMode::Light;
                    }
                }
                "font_size" => {
                    if let Ok(n) = value.parse::<f32>() {
                        s.font_size = n.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                    }
                }
                "font_family" => {
                    if let Some(f) = FontFamily::from_str(value) {
                        s.font_family = f;
                    }
                }
                "line_height" => {
                    if let Ok(n) = value.parse::<f32>() {
                        s.line_height = n.clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT);
                    }
                }
                "page_width" => {
                    if let Ok(n) = value.parse::<f32>() {
                        s.page_width = n.clamp(MIN_PAGE_WIDTH, MAX_PAGE_WIDTH);
                    }
                }
                "tab_width" => {
                    if let Ok(n) = value.parse::<f32>() {
                        s.tab_width = n.clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH);
                    }
                }
                "code_line_numbers" => {
                    if let Some(b) = parse_bool(value) {
                        s.code_line_numbers = b;
                    }
                }
                "show_invisibles" => {
                    if let Some(b) = parse_bool(value) {
                        s.show_invisibles = b;
                    }
                }
                "source_mode" => {
                    if let Some(b) = parse_bool(value) {
                        s.source_mode = b;
                    }
                }
                "auto_pair" => {
                    if let Some(b) = parse_bool(value) {
                        s.auto_pair = b;
                    }
                }
                "show_word_count" => {
                    if let Some(b) = parse_bool(value) {
                        s.show_word_count = b;
                    }
                }
                "sidebar_expanded" => {
                    if let Some(b) = parse_bool(value) {
                        s.sidebar_expanded = b;
                    }
                }
                "startup" => {
                    if let Some(m) = StartupMode::from_str(value) {
                        s.startup = m;
                    }
                }
                _ => {}
            }
        }
        s
    }

    /// Write settings to `path` atomically (write-then-rename).
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        let body = format!(
            "theme={}\n\
             font_size={}\n\
             font_family={}\n\
             line_height={}\n\
             page_width={}\n\
             tab_width={}\n\
             code_line_numbers={}\n\
             show_invisibles={}\n\
             source_mode={}\n\
             auto_pair={}\n\
             show_word_count={}\n\
             sidebar_expanded={}\n\
             startup={}\n",
            self.theme.as_str(),
            self.font_size,
            self.font_family.as_str(),
            self.line_height,
            self.page_width,
            self.tab_width,
            self.code_line_numbers,
            self.show_invisibles,
            self.source_mode,
            self.auto_pair,
            self.show_word_count,
            self.sidebar_expanded,
            self.startup.as_str(),
        );
        crate::fsutil::write_atomic(path, body.as_bytes())
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_light_expanded() {
        let s = Settings::default();
        assert_eq!(s.theme, ThemeMode::Light);
        assert!(s.sidebar_expanded);
        assert_eq!(s.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(s.font_family, FontFamily::Sans);
        assert_eq!(s.line_height, DEFAULT_LINE_HEIGHT);
        assert_eq!(s.page_width, DEFAULT_PAGE_WIDTH);
        assert_eq!(s.tab_width, DEFAULT_TAB_WIDTH);
        assert!(s.auto_pair);
        assert!(s.show_word_count);
        assert!(!s.source_mode);
        assert_eq!(s.startup, StartupMode::LastNote);
    }

    #[test]
    fn missing_file_yields_defaults() {
        let s = Settings::load("/nonexistent/wisp/settings");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("wisp-settings-{}", crate::NoteId::new()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings");
        let original = Settings {
            theme: ThemeMode::Auto,
            font_size: 21.0,
            font_family: FontFamily::Serif,
            line_height: 1.8,
            page_width: 900.0,
            tab_width: 2.0,
            code_line_numbers: true,
            show_invisibles: true,
            source_mode: true,
            auto_pair: false,
            show_word_count: false,
            sidebar_expanded: false,
            startup: StartupMode::NewNote,
        };
        original.save(&path).unwrap();
        assert_eq!(Settings::load(&path), original);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_dark_key_maps_to_theme() {
        let dir = std::env::temp_dir().join(format!("wisp-settings-{}", crate::NoteId::new()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings");
        fs::write(&path, "dark=yes\n").unwrap();
        assert_eq!(Settings::load(&path).theme, ThemeMode::Dark);
        fs::write(&path, "dark=false\n").unwrap();
        assert_eq!(Settings::load(&path).theme, ThemeMode::Light);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn theme_key_takes_precedence_over_legacy_dark() {
        // When both are present, the explicit `theme=` line wins (whichever
        // comes last in the file does; here theme follows dark).
        let dir = std::env::temp_dir().join(format!("wisp-settings-{}", crate::NoteId::new()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings");
        fs::write(&path, "dark=yes\ntheme=light\n").unwrap();
        assert_eq!(Settings::load(&path).theme, ThemeMode::Light);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn font_size_is_clamped_on_load() {
        let dir = std::env::temp_dir().join(format!("wisp-settings-{}", crate::NoteId::new()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings");
        fs::write(&path, "font_size=999\n").unwrap();
        assert_eq!(Settings::load(&path).font_size, MAX_FONT_SIZE);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_and_malformed_lines_ignored() {
        let dir = std::env::temp_dir().join(format!("wisp-settings-{}", crate::NoteId::new()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings");
        fs::write(&path, "# comment\nbogus line\nfuture_key=1\ndark=yes\n").unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.theme, ThemeMode::Dark);
        assert_eq!(s.font_size, DEFAULT_FONT_SIZE);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn auto_theme_resolves_from_system() {
        assert!(ThemeMode::Auto.resolve(Some(true)));
        assert!(!ThemeMode::Auto.resolve(Some(false)));
        assert!(!ThemeMode::Auto.resolve(None));
        assert!(ThemeMode::Dark.resolve(None));
        assert!(!ThemeMode::Light.resolve(Some(true)));
    }

    #[test]
    fn source_mode_loads_and_defaults_false() {
        // Missing key falls back to the default (false).
        let dir = std::env::temp_dir().join(format!("wisp-settings-{}", crate::NoteId::new()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings");
        fs::write(&path, "theme=dark\n").unwrap();
        assert!(!Settings::load(&path).source_mode);
        // Explicit value is honoured.
        fs::write(&path, "source_mode=true\n").unwrap();
        assert!(Settings::load(&path).source_mode);
        fs::remove_dir_all(&dir).ok();
    }
}
