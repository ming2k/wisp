//! Block-level rendering: each Markdown block kind (fenced code, paragraph,
//! GFM table) has its own scan + paint + hit-test triplet plus a caret-source
//! reveal rule (the block renders as raw source while the caret sits on a
//! trigger line, e.g. the opening fence or any line inside a paragraph).
//!
//! The main `paint_note` / `hit_test_note` loop in [`crate::page`] dispatches
//! to these via the line-index lookups each scanner returns.

mod code;
mod paragraph;
mod table;

pub(crate) use code::*;
pub(crate) use paragraph::*;
pub(crate) use table::*;
