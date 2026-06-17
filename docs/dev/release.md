# Release

How to cut a wisp release. wisp is pre-1.0 and unreleased; this is the
process to follow once a release is made, not a description of past releases.

## Preconditions

- The working tree is clean and on the default branch.
- A sibling `flux` checkout is built (see [Setup](setup.md)) and the flux
  versions wisp pins are tagged.
- `cargo build` and `cargo test` pass.

## Versioning and changelog

1. Choose the new version under semantic versioning. While pre-1.0, breaking
   changes bump the minor field.
2. Update `version` in the workspace `Cargo.toml` (`[workspace.package]`).
3. Move the `Unreleased` entries in [`CHANGELOG.md`](../../CHANGELOG.md) into a
   new dated version section, and add migration notes if users must change
   anything.

## Build and test gates

```bash
cargo build --release
cargo test
cargo run -p wisp-app -- --png scratch/release-check.png
```

The `--png` render is a smoke check that the flux pipeline links and runs in
the release profile.

## Artifacts

1. Build the release binary: `cargo build --release -p wisp-app`.
2. Note that the binary's rpath points at the local flux `build-rs`
   directories; a distributable build must instead link against installed
   flux libraries. Resolve flux packaging before publishing binaries.
3. Tag the release in version control.

## Post-release checks

- A fresh checkout builds and tests from the documented [Setup](setup.md)
  steps alone.
- The [README](../../README.md) quick start still works.

## See Also

- [Setup](setup.md)
- [Roadmap](roadmap.md)
