//! User-facing preferences, persisted in the store's config root.
//!
//! Settings are deliberately tiny and headless (no graphics types), so the
//! model stays unit-testable. They are stored as a plain `key=value` text file
//! under the config root — same philosophy as the notes themselves: portable,
//! greppable, and recoverable. Unknown keys are ignored and missing keys fall
//! back to defaults, so the format is forward- and backward-compatible.

use std::fs;
use std::io;
use std::path::Path;

/// The body text size, in logical pixels, the editor starts at.
pub const DEFAULT_FONT_SIZE: f32 = 17.0;
/// The smallest / largest body text size the UI offers.
pub const MIN_FONT_SIZE: f32 = 12.0;
pub const MAX_FONT_SIZE: f32 = 28.0;

/// Persisted user preferences.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Use the dark theme (otherwise light).
    pub dark: bool,
    /// Editor body text size, logical pixels (headings scale from this).
    pub font_size: f32,
    /// Whether the sidebar starts expanded.
    pub sidebar_expanded: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: false,
            font_size: DEFAULT_FONT_SIZE,
            sidebar_expanded: true,
        }
    }
}

impl Settings {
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
                "dark" => {
                    if let Some(b) = parse_bool(value) {
                        s.dark = b;
                    }
                }
                "font_size" => {
                    if let Ok(n) = value.parse::<f32>() {
                        s.font_size = n.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                    }
                }
                "sidebar_expanded" => {
                    if let Some(b) = parse_bool(value) {
                        s.sidebar_expanded = b;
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
            "dark={}\nfont_size={}\nsidebar_expanded={}\n",
            self.dark, self.font_size, self.sidebar_expanded
        );
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, body)?;
        fs::rename(&tmp, path)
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
        assert!(!s.dark);
        assert!(s.sidebar_expanded);
        assert_eq!(s.font_size, DEFAULT_FONT_SIZE);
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
            dark: true,
            font_size: 21.0,
            sidebar_expanded: false,
        };
        original.save(&path).unwrap();
        assert_eq!(Settings::load(&path), original);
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
        assert!(s.dark);
        assert_eq!(s.font_size, DEFAULT_FONT_SIZE);
        fs::remove_dir_all(&dir).ok();
    }
}
