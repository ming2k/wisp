# How to Add a flux Binding

Expose a flux C function to wisp. flux's Rust bindings live in the flux
checkout, not in wisp; wisp grows them on demand.

This assumes a working build; see [Setup](../dev/setup.md).

## Add a safe wrapper to an existing binding

Most additions are a new safe method over a function the `-sys` crate already
exposes (bindgen binds the whole public header). For a flux function:

1. Open the safe crate, `flux/crates/flux/src/lib.rs` (or
   `flux/crates/flux/src/text.rs` for the text submodule).
2. Add a method on the relevant RAII type that calls the `sys` function inside
   `unsafe`, mapping the result with the crate's error helper. Match the
   ownership and lifetime contract from the C header.
3. Rebuild from the wisp root with `cargo build`; the path dependency picks up
   the change.

For example, wisp added an offscreen surface, pixel readback, and an `Arena`
wrapper to flux's safe crate this way.

## Add a binding for a flux library that has none

If a flux companion library has no Rust binding at all (the model the separate
[`loom`](../explanation/flux-stack.md) project follows), create one mirroring
flux's layout: a `<lib>-sys` crate (bindgen over the public header) and a
safe crate.

1. Build the library into a `build/` directory so its meson *uninstalled*
   pkg-config is available (see [Setup](../dev/setup.md)).
2. Create the `-sys` crate: a `build.rs` that probes the library via
   pkg-config (prepending its `meson-uninstalled` dir to `PKG_CONFIG_PATH`
   from a `<LIB>_BUILD_DIR` env var, mirroring flux-sys / loom-sys), bakes an
   rpath, and runs bindgen over a `wrapper.h` that includes the public
   header. Allowlist the library's symbols plus the flux types its signatures
   touch.
3. Create the safe crate. Accept flux's `Device`, `Canvas`, and `Arena`
   handles where the C functions need them and cast their raw pointers to the
   ABI-identical types the `-sys` crate declares.
4. Wire a `<LIB>_BUILD_DIR` environment variable in wisp's
   `.cargo/config.toml` and add the safe crate to the workspace dependencies.

loom's binding (`loom/crates/loom-sys`, `loom/crates/loom`) is the worked
example.

## Make wisp's binary find the library at runtime

`wisp-app`'s build script bakes an rpath for each sibling build tree so the
binary loads the freshly built libraries instead of any copy under `/usr/lib`.
Add a new library's build directory there if you introduce one.

## See Also

- [The flux Stack](../explanation/flux-stack.md)
- [Setup](../dev/setup.md)
