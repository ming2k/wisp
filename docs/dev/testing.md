# Testing

How to run, interpret, and extend wisp's tests. For environment setup, see
[Setup](setup.md).

## Scope

This page covers wisp's own tests: the `wisp-md` and `wisp-core` unit tests
and the headless render checks. It does not cover testing the flux libraries,
which have their own suites in the flux checkout.

## Test Model

- **Unit tests** live in `#[cfg(test)]` modules beside the code they cover,
  in `wisp-md` (the Markdown stack: parsing, editor, HTML export) and
  `wisp-core` (identity, store, settings). These need no GPU.
- **Headless render checks** run the full Rust-to-flux canvas pipeline against
  an offscreen surface and read pixels back. They are exercised through the
  `wisp --png` and `wisp --png-media` commands and are the basis for future
  pixel-level assertions.

## Run Tests

```bash
cargo test
```

Run one crate or one test:

```bash
cargo test -p wisp-md
cargo test -p wisp-md edit::tests::up_down_preserve_goal_column
```

Render the headless checks (produces images under `scratch/`):

```bash
cargo run -p wisp-app -- --png scratch/note.png
cargo run -p wisp-app -- --png-media scratch/media.png
```

## Continuous Integration

GitHub Actions runs two tracks on every push and pull request (see
`.github/workflows/ci.yml`):

| Track | Coverage | Needs |
|-------|----------|-------|
| `core` | `cargo fmt --check`, `cargo clippy -p wisp-md -p wisp-core`, `cargo test -p wisp-md -p wisp-core`, `cargo doc -p wisp-md -p wisp-core` | Rust toolchain only — no flux, no Vulkan. Fast feedback for Markdown / model / store / editor changes. |
| `full` | `cargo build/clippy/test --workspace` plus the headless render smoke test | The full flux + Vulkan + FreeType / HarfBuzz / Wayland stack. Built against a sibling flux checkout via Clang 19. Software Vulkan via lavapipe so no GPU is required. `continue-on-error: true` while the flux pin stabilises. |

The `full` track uses lavapipe (Mesa's software Vulkan) so it can run on
CI runners without a discrete GPU.

## Coverage

| Area | Where | When to run |
|------|-------|-------------|
| `NoteId` ordering and round-trip | `wisp-core/src/id.rs` | Changing id format |
| Title derivation | `wisp-core/src/note.rs` | Changing title rules |
| Block and inline parsing | `wisp-md/src/doc.rs` | Changing the Markdown subset |
| Editor caret and edits | `wisp-md/src/edit.rs` | Changing editing behavior |
| HTML export | `wisp-md/src/export.rs` | Changing HTML emission / escaping |
| Store save/load/list/search/media | `wisp-core/src/store.rs` | Changing persistence |
| Canvas + text + image rendering | `wisp --png[-media]` | Changing the page painter or `wisp-render` |

## Interpret Failures

| Symptom | Look first at |
|---------|---------------|
| Caret or movement test fails | `wisp-md/src/edit.rs` boundary helpers |
| Parser test fails | `wisp-md/src/doc.rs` classification order |
| Store test fails on timestamps | filesystem mtime resolution; the test sleeps to disambiguate |
| `--png` panics on device creation | flux libraries not built or not found; see [Setup](setup.md) |

## Sanitizers

wisp's Rust code has no sanitizer configuration of its own. To chase a fault
suspected in the flux C libraries, build flux with its AddressSanitizer
configuration and run the relevant wisp command against that build directory.

## Add a Test

- Put unit tests in a `#[cfg(test)] mod tests` block in the same file as
  the code under test.
- Keep tests deterministic and GPU-free in `wisp-md` and `wisp-core`. Use a
  unique temp directory per test for store tests and remove it on drop.
- Name tests for the behavior they assert, not the function they call.
- Do not add a `wisp-md` or `wisp-core` dependency on `wisp-render` or flux;
  the model must stay headless and fast.

## Manual or Example Verification

To verify rendering changes by eye, run a headless render and open the PNG, or
run the window (`cargo run -p wisp-app`) on a Linux desktop with a Vulkan
device (Wayland). The window and headless paths share one page
painter, so a correct PNG implies a correct window frame.

## See Also

- [Setup](setup.md)
- [Project Layout](project-layout.md)
- [CLI Reference](../reference/cli.md)
