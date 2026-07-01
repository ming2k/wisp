# wisp

A what-you-see-is-what-you-get note-taking app built in Rust on the
[optics](../optics) graphics stack (flux / lens / iris).

## What It Is

Open wisp and just write. Capturing a thought should feel instant — no file
dialogs, no folder hierarchies, no "where do I save this?". Notes are managed
for you. Formatting is live and inline: select text to style it from a compact
floating toolbar, use familiar shortcuts like `Ctrl+B`, and keep writing in
plain text without treating Markdown syntax as the main interface. Markdown
remains the portable serialization and export path; the editor works over a
typed document model. Images embed inline.

It is for people who take notes constantly and do not want to manage files
while they think.

## Quick Start

wisp links the C libraries from the `optics` graphics stack (a sibling
checkout at `../optics`). Build them once — all three C libraries live in one
meson project, so a single `meson setup` + `compile` builds flux, lens, and
iris together into a shared `build/` directory — then run wisp. Full
prerequisites are in [Setup](docs/dev/setup.md).

```bash
# Build flux + lens + iris (once). -Dtext=true enables text shaping.
cd ../optics
meson setup build -Dtext=true
meson compile -C build

# Run wisp
cd ../wisp
cargo run -p wisp-app                          # open the editor window
cargo run -p wisp-app -- --png scratch/a.png   # or render a note headlessly
```

New here? Follow [Getting Started](docs/tutorials/01-getting-started.md).

## Documentation

Full documentation lives in [`docs/`](docs/index.md): tutorials, how-to
guides, API and CLI reference, design explanation, and architecture decision
records.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the contributor docs under
[`docs/dev/`](docs/dev/index.md). Report security issues per
[SECURITY.md](SECURITY.md).

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
