//! Decoding embedded images and uploading them to the GPU once, keyed by their
//! note-relative reference so a note that shows the same image many times (or
//! redraws every frame) uploads it only once.

use std::collections::HashMap;

/// A decoded, uploaded image plus its pixel dimensions (for aspect-correct
/// layout).
pub struct CachedImage {
    pub image: flux::Image,
    pub width: u32,
    pub height: u32,
}

/// Reference → uploaded texture. Owns the GPU images for its lifetime.
#[derive(Default)]
pub struct ImageCache {
    map: HashMap<String, CachedImage>,
}

impl ImageCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `key` is already uploaded.
    pub fn contains(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    /// The uploaded image for `key`, if present.
    pub fn get(&self, key: &str) -> Option<&CachedImage> {
        self.map.get(key)
    }

    /// Decode `bytes` (PNG/JPEG) to RGBA8, upload through `device`, and cache it
    /// under `key`. No-op if already present. Errors are returned so the caller
    /// can fall back to an alt-text placeholder.
    pub fn load(
        &mut self,
        device: &flux::Device,
        key: &str,
        bytes: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.map.contains_key(key) {
            return Ok(());
        }
        let decoded = image::load_from_memory(bytes)?.to_rgba8();
        let (width, height) = decoded.dimensions();
        let image = flux::Image::from_bytes(
            device,
            width,
            height,
            flux::Format::FLUX_FORMAT_RGBA8_UNORM,
            &decoded.into_raw(),
        )?;
        self.map.insert(
            key.to_string(),
            CachedImage {
                image,
                width,
                height,
            },
        );
        Ok(())
    }
}
