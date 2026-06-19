//! Transient, non-blocking user-facing messages drawn over the chrome.
//!
//! stderr is for developers; users never see it. A toast is the standard
//! surrogate for "something went wrong / something happened" without modal
//! interruption: a short message that fades after a few seconds. Used for
//! save failures, dropped-file rejection, clipboard errors, autosave
//! confirmations, etc.
//!
//! The store is a `VecDeque` keyed on `(text, level, expiry)`. Chrome polls
//! [`Toasts::active`] each frame, which drops anything past its expiry
//! before returning. Cap is small ([`MAX_TOASTS`]) so a chatty loop can't
//! fill the screen.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How urgent the message is — drives colour and lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Neutral confirmation ("Saved"). Fades fast.
    Info,
    /// Recoverable failure ("Could not paste — clipboard busy").
    Warn,
    /// Operation failed ("Save failed: disk full"). Sticks around longer.
    Error,
}

impl Level {
    fn lifetime(self) -> Duration {
        match self {
            Level::Info => Duration::from_millis(2_500),
            Level::Warn => Duration::from_millis(4_000),
            Level::Error => Duration::from_millis(7_000),
        }
    }
}

/// One in-flight toast.
#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub level: Level,
    pub expiry: Instant,
}

impl Toast {
    fn new(text: impl Into<String>, level: Level) -> Self {
        Toast {
            text: text.into(),
            level,
            expiry: Instant::now() + level.lifetime(),
        }
    }
}

/// Maximum simultaneous toasts. Older ones are evicted FIFO when this is
/// exceeded — a chatty error loop should degrade to flicker, not a stack.
pub const MAX_TOASTS: usize = 4;

/// Append-only store of live toasts; chrome polls it each frame.
#[derive(Debug, Default)]
pub struct Toasts {
    items: VecDeque<Toast>,
}

impl Toasts {
    pub fn new() -> Self {
        Toasts::default()
    }

    /// Push an info-level toast.
    pub fn info(&mut self, text: impl Into<String>) {
        self.push(Toast::new(text, Level::Info));
    }

    /// Push a warn-level toast.
    pub fn warn(&mut self, text: impl Into<String>) {
        self.push(Toast::new(text, Level::Warn));
    }

    /// Push an error-level toast.
    pub fn error(&mut self, text: impl Into<String>) {
        self.push(Toast::new(text, Level::Error));
    }

    /// Push a pre-built toast, evicting the oldest if at capacity.
    fn push(&mut self, toast: Toast) {
        if self.items.len() >= MAX_TOASTS {
            self.items.pop_front();
        }
        self.items.push_back(toast);
    }

    /// Drop toasts whose lifetime has expired. Called each frame by chrome.
    pub fn tick(&mut self) {
        let now = Instant::now();
        self.items.retain(|t| t.expiry > now);
    }

    /// The currently visible toasts, oldest-first.
    pub fn active(&self) -> &VecDeque<Toast> {
        &self.items
    }

    /// True when no toasts are visible.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_warn_error_have_increasing_lifetimes() {
        assert!(Level::Info.lifetime() < Level::Warn.lifetime());
        assert!(Level::Warn.lifetime() < Level::Error.lifetime());
    }

    #[test]
    fn capacity_evicts_oldest() {
        let mut t = Toasts::new();
        // Push 2 more than capacity so two are evicted.
        for i in 0..(MAX_TOASTS + 2) {
            t.info(format!("msg {i}"));
        }
        let active = t.active();
        assert_eq!(active.len(), MAX_TOASTS);
        // Oldest survivors are the most recent MAX_TOASTS pushed.
        assert_eq!(active.front().unwrap().text, "msg 2");
        assert_eq!(
            active.back().unwrap().text,
            format!("msg {}", MAX_TOASTS + 1)
        );
    }

    #[test]
    fn tick_drops_expired() {
        let mut t = Toasts::new();
        let mut ancient = Toast::new("old", Level::Info);
        ancient.expiry = Instant::now() - Duration::from_secs(1);
        t.items.push_back(ancient);
        t.info("new");
        t.tick();
        assert_eq!(t.active().len(), 1);
        assert_eq!(t.active()[0].text, "new");
    }
}
