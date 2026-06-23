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
//! As of ADR-0009, the real parser produces a [`wisp_doc::Doc`] (the typed
//! object graph IR) via [`doc::parse_md`], and [`doc::serialize_md`] is its
//! inverse — together they form the bidirectional Markdown ↔ Doc bridge.
//! [`doc::parse`] remains as a thin projection back to the historical
//! [`doc::Block`] vector so existing callers (HTML export, search) keep
//! working unchanged; it will be retired once those callers migrate to
//! consuming `Doc` directly (milestone 2). The editor ([`edit`]) still
//! operates on the source buffer today and moves to the IR in milestone 3.
//!
//! Modules: [`doc`] (Markdown → `Doc`, plus the legacy `Block` projection),
//! [`edit`] (the caret/editor model over a Markdown source buffer), and
//! [`export`] (Markdown → HTML). See `docs/explanation/architecture.md`,
//! `docs/explanation/wysiwyg-editor.md`, and ADR-0009.

pub mod doc;
pub mod edit;
pub mod export;

pub use doc::{
    fence_lang, inline_spans, is_closing_fence, opening_fence, parse, parse_md, serialize_md,
    wikilink_at, Block, Span,
};
pub use edit::Editor;
pub use export::to_html;
