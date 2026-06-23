# wisp

A what-you-see-is-what-you-get note-taking app built in Rust on the
[flux](../flux) / [loom](../loom) graphics stack.

## What It Is

Open wisp and just write. Capturing a thought should feel instant — no file
dialogs, no folder hierarchies, no "where do I save this?". Notes are managed
for you. Formatting is live and inline, like [Typora](https://typora.io):
type `# Title` and see a heading, type `**bold**` and see bold — the Markdown
is the document, rendered as you go. Images embed inline.

It is for people who take notes constantly and do not want to manage files
while they think.

## Quick Start

wisp links the C libraries from the `optics` graphics stack (a sibling
checkout at `../optics`), so build them once, then run wisp. Full
prerequisites are in [Setup](docs/dev/setup.md).

```bash
# Build the optics C libraries (once):
cd ../optics/flux && meson setup build -Dtext=true && meson compile -C build
cd ../optics/lens && meson setup build && meson compile -C build
cd ../optics/iris && meson setup build && meson compile -C build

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
