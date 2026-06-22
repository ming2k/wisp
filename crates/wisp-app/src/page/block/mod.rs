//! Block-level rendering: each Markdown block kind (fenced code, paragraph,
//! GFM table) has its own scan + paint + hit-test triplet. Source reveal for
//! block markers (the opening fence, the `#`/`-`/`>`/`[ ]` prefix on a
//! stand-alone line) is decided per line by the main loop in [`crate::page`];
//! inline markup inside any block reveals per element via the shared
//! [`crate::page::inline::render_inline_with_reveal`].
//!
//! The main `paint_note` / `hit_test_note` loop in [`crate::page`] dispatches
//! to these via the line-index lookups each scanner returns.

mod code;
mod paragraph;
mod table;

pub(crate) use code::*;
pub(crate) use paragraph::*;
pub(crate) use table::*;
