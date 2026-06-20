//! wisp-core — the document model and the auto-managed note store.
//!
//! No graphics dependency: everything here is pure logic, unit-testable and
//! reusable for headless tooling (import/export, search indexing).
//!
//! Modules: [`id`] (note identity), [`note`] (the note), [`doc`] (Markdown
//! parsing into blocks and inline spans), [`edit`] (the caret/editor model),
//! [`settings`] (persisted preferences), [`aliases`] (user-set note titles),
//! [`groups`] (user-defined note groups), and [`store`] (the auto-managed
//! note + media store). See `docs/explanation/architecture.md` and
//! `docs/dev/roadmap.md`.

pub mod aliases;
pub mod doc;
pub mod edit;
pub mod export;
pub mod fsutil;
pub mod groups;
pub mod id;
pub mod note;
pub mod settings;
pub mod store;

pub use aliases::Aliases;
pub use doc::{inline_spans, is_closing_fence, opening_fence, parse, wikilink_at, Block, Span};
pub use edit::Editor;
pub use export::to_html;
pub use groups::Groups;
pub use id::NoteId;
pub use note::Note;
pub use settings::{FontFamily, Settings, StartupMode, ThemeMode};
pub use store::{NoteMeta, Store};
