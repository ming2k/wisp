//! Visual theme: the colours wisp paints with. Two presets to start.

use crate::color::Rgba;

/// The palette the editor and chrome draw with. Extended as block painters
/// and text styling come online.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    /// Page / editor background.
    pub background: Rgba,
    /// Body text.
    pub text: Rgba,
    /// De-emphasised text (markup affordances, metadata).
    pub muted: Rgba,
    /// Accent (links, caret, active markers).
    pub accent: Rgba,
    /// Selection highlight (semi-transparent over background).
    pub selection: Rgba,
    /// Code-block / inline-code background.
    pub code_bg: Rgba,
}

impl Theme {
    /// A calm light theme.
    pub const fn light() -> Self {
        Self {
            background: Rgba::hex(0xFBFBFA),
            text: Rgba::hex(0x2E2E2E),
            muted: Rgba::hex(0x9B9B9B),
            accent: Rgba::hex(0x3B82F6),
            selection: Rgba::hex(0x3B82F6).with_alpha(96),
            code_bg: Rgba::hex(0xF0F0EE),
        }
    }

    /// A low-glare dark theme.
    pub const fn dark() -> Self {
        Self {
            background: Rgba::hex(0x1E1E1E),
            text: Rgba::hex(0xE6E6E6),
            muted: Rgba::hex(0x808080),
            accent: Rgba::hex(0x6AA1FF),
            selection: Rgba::hex(0x6AA1FF).with_alpha(96),
            code_bg: Rgba::hex(0x2A2A2A),
        }
    }

    /// Whether this theme is the dark variant (or close enough). Used to pick
    /// a matching syntax-highlight palette without threading a bool through
    /// every caller.
    pub fn is_dark(self) -> bool {
        // The dark theme's background is well below this luminance threshold;
        // the light theme is well above. Future themes fall on whichever side
        // their background luminance suggests.
        let r = self.background.r as u32;
        let g = self.background.g as u32;
        let b = self.background.b as u32;
        (r + g + b) / 3 < 128
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}
