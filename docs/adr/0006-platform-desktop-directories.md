# ADR-0006: Store follows platform desktop directory conventions

- Status: Accepted
- Date: 2026-06-19

## Context

wisp is a desktop application that needs durable, user-specific storage for
notes, media, drafts, and preferences. Where these files live affects backup
behavior, discoverability, portability, and how well wisp integrates with the
host operating system. Early versions of the store kept everything in a single
root directory (`~/.local/share/wisp` on all platforms), which ignored platform
conventions on macOS and Windows and mixed user data with user preferences.

## Decision

The store has two separate roots, chosen according to the desktop conventions
of each platform:

- **Data root** holds notes, media, drafts, trash, and aliases.
- **Config root** holds `settings`.

| Platform | Data root | Config root |
|----------|-----------|-------------|
| Linux | `$XDG_DATA_HOME/wisp` or `~/.local/share/wisp` | `$XDG_CONFIG_HOME/wisp` or `~/.config/wisp` |
| macOS | `~/Library/Application Support/wisp` | `~/Library/Preferences/wisp` |
| Windows | `%LOCALAPPDATA%/wisp` | `%APPDATA%/wisp` |

`Store::open_default()` uses these platform directories. `Store::open(root)`
continues to place both roots at `root`, which is convenient for tests and
explicit store paths. `Store::open_with_config(data, config)` is available for
cases that need explicit separation.

For backward compatibility, loading settings first checks the config root and
falls back to the legacy location in the data root. The next explicit save
writes settings to the config root, completing a lazy migration.

## Alternatives

- **Keep a single root on all platforms.** Simpler code, but violates user
  expectations on macOS and Windows and prevents separating data from config.
- **Implement platform detection by hand with `cfg` and environment
  variables.** Avoids a dependency, but duplicates well-tested logic and is
  more likely to mishandle edge cases (e.g. roaming profiles on Windows,
  sandboxed home directories).
- **Use a Rust crate dedicated to XDG only.** Would not solve macOS/Windows
  conventions.

The `directories` crate is widely used, actively maintained, and maps exactly
onto the three platform conventions above, so it is the best long-term choice.

## Consequences

- wisp now behaves like a native desktop app on Linux, macOS, and Windows.
- User data and user configuration are separated, matching backup and sync
  tool expectations.
- Existing Linux users who previously had `settings` at
  `~/.local/share/wisp/settings` are migrated lazily: the old file is still
  read, and the next settings change writes to `~/.config/wisp/settings`.
- The `Store` API gained `data_root()`, `config_root()`, and
  `open_with_config()` while keeping `open()` for the single-root case.
- A new dependency (`directories`) is added to `wisp-core`.

## See Also

- [Storage Model](../explanation/storage-model.md)
- [ADR-0002: Notes are plain Markdown in an auto-managed store](0002-plain-markdown-managed-store.md)
