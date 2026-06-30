# Release

How to cut a wisp release. wisp is pre-1.0; the on-disk note format is stable
but library APIs and the UI may change between minor versions.

## Preconditions

- The working tree is clean and on the default branch.
- Sibling `optics` checkout is built (see [Setup](setup.md)) and the versions
  wisp pins are tagged.
- `cargo build` and `cargo test` pass, and CI is green on all platforms.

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

## Distributable binaries (linking installed flux + lens + iris)

The default `cargo build` bakes an rpath into the binary that points at the
sibling `build/libs/` directories (so a dev checkout "just runs"). That
binary will not load `libflux.so` / `liblens.so` / `libiris.so` on any other
machine. For a distributable build, install the optics libraries into a
system prefix first, then build with the release flags so neither wisp nor
the `-sys` crates emit a dev-tree rpath:

```bash
# 1. Install flux + lens + iris into a prefix (once, per revision wisp pins).
PREFIX=/usr/local   # or /usr, or a staging dir for packaging
meson setup --prefix="$PREFIX" ../optics/build
meson compile -C ../optics/build && meson install -C ../optics/build

# 2. Build wisp against the installed libraries. PKG_CONFIG_PATH lets
#    pkg-config find flux.pc / lens.pc / iris.pc (only needed for
#    non-standard prefixes like /opt or a staging dir; /usr and /usr/local
#    are searched by default).
PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig" \
WISP_RELEASE=1 FLUX_USE_INSTALLED=1 LENS_USE_INSTALLED=1 IRIS_USE_INSTALLED=1 \
  cargo build --release -p wisp-app
```

- `WISP_RELEASE=1` makes wisp's own `build.rs` skip its dev-tree rpath.
- `FLUX_USE_INSTALLED=1` / `LENS_USE_INSTALLED=1` / `IRIS_USE_INSTALLED=1`
  make each `-sys` build script ignore the sibling build tree and link the
  system-installed libraries via pkg-config, with no rpath baked in. (They
  are also chosen automatically when the build tree is absent, so a clean
  build environment needs no flag.)

The resulting binary resolves `libflux.so` / `liblens.so` / `libiris.so`
through the loader's standard search path (`ldconfig` for `/usr`/`/usr/local`;
a packaging step can set a fixed install rpath/runpath via its own tooling).
Verify with:

```bash
readelf -d target/release/wisp | rg -i 'rpath|runpath'   # expect nothing
ldd target/release/wisp | rg 'flux|lens|iris'            # resolves to $PREFIX
```

## Artifacts

1. Build the release binary as above.
2. Tag the release in version control (`git tag v0.1.0`).

## Post-release checks

- A fresh checkout builds and tests from the documented [Setup](setup.md)
  steps alone.
- The [README](../../README.md) quick start still works.

## See Also

- [Setup](setup.md)
- [Roadmap](roadmap.md)
