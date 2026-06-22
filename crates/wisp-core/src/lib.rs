//! wisp-core — identity, persistence, and user data for the note store.
//!
//! No graphics dependency: everything here is pure logic, unit-testable and
//! reusable for headless tooling (search indexing, store maintenance). The
//! Markdown WYSIWYG engine (block parsing, inline spans, the editor) now
//! lives in the `wisp-md` crate; wisp-core depends on it for the
//! `Note` body shape but owns the surrounding identity, storage, and
//! preferences.
//!
//! Modules: [`id`] (note identity), [`note`] (the note), [`settings`] (persisted
//! preferences), [`aliases`] (user-set note titles), [`groups`] (user-defined
//! note groups), and [`store`] (the auto-managed note + media store). See
//! `docs/explanation/architecture.md` and `docs/dev/roadmap.md`.

pub mod aliases;
pub mod fsutil;
pub mod groups;
pub mod id;
pub mod note;
pub mod settings;
pub mod store;

pub use aliases::Aliases;
pub use groups::Groups;
pub use id::NoteId;
pub use note::Note;
pub use settings::{FontFamily, Settings, StartupMode, ThemeMode};
pub use store::{NoteMeta, Store};
