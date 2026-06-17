//! Straight (non-premultiplied) 8-bit RGBA, with conversion to flux's packed
//! `flux_color`.

/// A straight-alpha RGBA colour. `a == 255` is fully opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Opaque colour from 8-bit components.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// From `0xRRGGBB` (opaque).
    pub const fn hex(rgb: u32) -> Self {
        Self::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// Same colour at a different opacity.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Pack into a flux `flux_color`, premultiplied. flux's canvas blends
    /// premultiplied SRC_OVER (`src + dst * (1 - src.a)`), so feeding a
    /// straight-alpha colour straight through `flux::rgba` would be treated
    /// as if it were already premultiplied — fine for opaque colours but
    /// visibly wrong for any alpha < 255 (e.g. the selection tint). We
    /// premultiply on the Rust side to mirror `flux_color_rgba_premul`,
    /// which is what the canvas expects.
    pub fn to_flux(self) -> u32 {
        if self.a == 255 {
            return flux::rgba(self.r, self.g, self.b, self.a);
        }
        if self.a == 0 {
            return 0;
        }
        let af = self.a as u32;
        let pr = ((self.r as u32 * af + 127) / 255) as u8;
        let pg = ((self.g as u32 * af + 127) / 255) as u8;
        let pb = ((self.b as u32 * af + 127) / 255) as u8;
        flux::rgba(pr, pg, pb, self.a)
    }
}

impl From<Rgba> for u32 {
    fn from(c: Rgba) -> u32 {
        c.to_flux()
    }
}
