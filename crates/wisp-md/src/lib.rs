//! wisp-md — wisp's Markdown stack: parsing, inline spans, and the
//! caret-driven editor over a Markdown source buffer.
//!
//! A pure-logic, GPU-free library. It owns no identity, persistence, or
//! settings: callers keep the `Note` (id, timestamps, body) themselves and
//! hand the library a body buffer to parse, render, or edit. The editor
//! model in [`edit`] is one possible editing surface over the parsed view —
//! it is not the only conceivable one, and downstream code can use
//! [`doc`] / [`export`] independently of it.
//!
//! Modules: [`doc`] (Markdown parsing into blocks and inline spans),
//! [`edit`] (the caret/editor model over a Markdown source buffer), and
//! [`export`] (Markdown → HTML). See `docs/explanation/architecture.md` and
//! `docs/explanation/wysiwyg-editor.md`.

pub mod doc;
pub mod edit;
pub mod export;

pub use doc::{inline_spans, is_closing_fence, opening_fence, parse, wikilink_at, Block, Span};
pub use edit::Editor;
pub use export::to_html;
