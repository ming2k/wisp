//! Decoding embedded images and uploading them to the GPU once, keyed by their
//! note-relative reference so a note that shows the same image many times (or
//! redraws every frame) uploads it only once.
//!
//! Bounded by an LRU policy ([`MAX_IMAGES`]): when the cache is full and a new
//! image loads, the least-recently-used entry is evicted (its GPU image
//! drops). That keeps memory in check for image-heavy notes without any
//! per-call bookkeeping in callers.

use std::collections::HashMap;

/// Maximum uploaded images kept resident. Each one holds a Vulkan image plus
/// its decoded RGBA8 buffer (~`4 * width * height` bytes during decode, then
/// just the GPU texture). Past this limit, the LRU is evicted.
pub const MAX_IMAGES: usize = 64;

/// A decoded, uploaded image plus its pixel dimensions (for aspect-correct
/// layout).
pub struct CachedImage {
    pub image: flux::Image,
    pub width: u32,
    pub height: u32,
}

/// Reference → uploaded texture. Owns the GPU images for its lifetime.
/// Insertion order is tracked so the least-recently-*inserted* entry can be
/// evicted when [`MAX_IMAGES`] is exceeded. (We don't track access order
/// to keep `get` `&self`, since the page painter borrows the cache
/// immutably; insertion-order LRU is enough to bound memory for image-
/// heavy notes.)
pub struct ImageCache {
    map: HashMap<String, CachedImage>,
    /// Insertion order, front = oldest. Kept in sync with `map`.
    order: Vec<String>,
}

impl Default for ImageCache {
    fn default() -> Self {
        ImageCache {
            map: HashMap::new(),
            order: Vec::new(),
        }
    }
}

impl ImageCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of images currently cached.
    pub fn len(&self) -> usize {
        self.map.len()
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
        // Evict if at capacity. Drop the GPU image (its Drop releases the
        // Vulkan resource).
        while self.map.len() >= MAX_IMAGES {
            if let Some(oldest) = self.order.first().cloned() {
                self.order.remove(0);
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push(key.to_string());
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

#[cfg(test)]
mod tests {
    use super::*;

    // We can't exercise load() without a GPU device, but the `order` field
    // is exercised by `load` and could be inspected by future tests via a
    // test-only accessor.

    #[test]
    fn default_is_empty() {
        let c = ImageCache::new();
        assert_eq!(c.len(), 0);
        assert!(!c.contains("anything"));
    }
}
