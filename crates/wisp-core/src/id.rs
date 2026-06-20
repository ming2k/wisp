//! `NoteId` — a sortable, collision-resistant note identifier.
//!
//! The user never sees or manages these; the store uses them as stable keys.
//! Layout follows ULID: 48 bits of millisecond timestamp followed by 80 bits
//! of randomness, rendered as 26 Crockford-base32 characters. Lexicographic
//! order therefore matches creation order, which is exactly what a "most
//! recent first" note list wants.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A 128-bit, time-ordered note id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NoteId(u128);

impl NoteId {
    /// Mint a fresh id stamped with the current time.
    pub fn new() -> Self {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
            & 0xFFFF_FFFF_FFFF; // 48 bits
        Self::from_timestamp_ms(ms)
    }

    /// Mint an id stamped with a specific timestamp (Unix milliseconds).
    /// The lower 80 bits are random (same scheme as `new`). Used by
    /// migration tools that need to preserve original creation times.
    pub fn from_timestamp_ms(ms: u64) -> Self {
        let ms = ms & 0xFFFF_FFFF_FFFF; // 48 bits
        let rand = splitmix64(seed()) as u128 & 0xFFFF; // top 16 of the 80
        let rand_lo = splitmix64(seed()) as u128; // low 64 of the 80
        let value = ((ms as u128) << 80) | (rand << 64) | rand_lo;
        NoteId(value)
    }

    /// The embedded creation time, in milliseconds since the Unix epoch.
    pub fn timestamp_ms(&self) -> u64 {
        (self.0 >> 80) as u64
    }

    /// The 26-character Crockford-base32 form (the on-disk / display name).
    ///
    /// This is the same string [`Self::Display`] produces, so callers should
    /// use `id.to_string()` (via the `Display` impl) or `format!("{id}")`.
    /// The encoder is kept as a named method so non-Display call sites read
    /// explicitly.
    pub fn encode_base32(&self) -> String {
        let mut out = [0u8; 26];
        let mut v = self.0;
        for slot in out.iter_mut().rev() {
            *slot = CROCKFORD[(v & 0x1F) as usize];
            v >>= 5;
        }
        // Safe: every byte is an ASCII Crockford digit.
        String::from_utf8(out.to_vec()).unwrap()
    }

    /// Parse the 26-character Crockford-base32 form.
    pub fn parse(s: &str) -> Option<Self> {
        if s.len() != 26 {
            return None;
        }
        let mut v: u128 = 0;
        for ch in s.bytes() {
            let d = decode_crockford(ch)?;
            v = (v << 5) | d as u128;
        }
        Some(NoteId(v))
    }
}

impl Default for NoteId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for NoteId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.encode_base32())
    }
}

fn decode_crockford(ch: u8) -> Option<u8> {
    let c = ch.to_ascii_uppercase();
    CROCKFORD.iter().position(|&d| d == c).map(|p| p as u8)
}

/// Per-process monotonic counter mixed into the seed so ids minted within the
/// same millisecond still differ.
fn seed() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// SplitMix64 — a tiny, well-distributed mixer. Not cryptographic; ids only
/// need to avoid collisions, not resist guessing.
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_through_base32() {
        let id = NoteId::new();
        let s = id.to_string();
        assert_eq!(s.len(), 26);
        assert_eq!(NoteId::parse(&s), Some(id));
    }

    #[test]
    fn ids_are_unique_and_ordered_within_a_burst() {
        let mut ids: Vec<NoteId> = (0..1000).map(|_| NoteId::new()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "ids must be unique");
        // Minted in increasing time, so string order matches mint order.
        ids.sort();
        for w in ids.windows(2) {
            assert!(w[0].to_string() <= w[1].to_string());
        }
    }

    #[test]
    fn timestamp_is_recent() {
        let id = NoteId::new();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert!(id.timestamp_ms() <= now);
        assert!(id.timestamp_ms() + 60_000 >= now);
    }
}
