# How to Add a flux Binding

Expose a flux C function to wisp. flux's Rust bindings live in the flux
checkout, not in wisp; wisp grows them on demand. The decision to own the
flux-text binding is [ADR-0004](../adr/0004-own-flux-text-bindings.md).

This assumes a working build; see [Setup](../dev/setup.md).

## Add a safe wrapper to an existing binding

Most additions are a new safe method over a function the `-sys` crate already
exposes (bindgen binds the whole public header). For a flux-core function:

1. Open the safe crate, `flux/core/bindings/rust/flux/src/lib.rs`.
2. Add a method on the relevant RAII type that calls the `sys` function inside
   `unsafe`, mapping the result with the crate's error helper. Match the
   ownership and lifetime contract from the C header.
3. Rebuild from the wisp root with `cargo build`; the path dependency picks up
   the change.

For example, wisp added an offscreen surface, pixel readback, and an `Arena`
wrapper to flux-core's safe crate this way.

## Add a binding for a flux library that has none

If the flux library has no Rust binding at all, create one mirroring
flux-core's layout: a `<lib>-sys` crate (bindgen over the public header) and a
safe crate.

1. Build the flux library into a dedicated `build-rs` directory so its meson
   *uninstalled* pkg-config is available (see [Setup](../dev/setup.md)).
2. Create the `-sys` crate: a `build.rs` that puts the library's and
   flux-core's `meson-uninstalled` directories on `PKG_CONFIG_PATH`, probes
   the library, bakes an rpath, and runs bindgen over a `wrapper.h` that
   includes the public header. Allowlist the library's symbols plus the
   flux-core types its signatures touch.
3. Create the safe crate. Accept flux-core's `Device`, `Canvas`, and `Arena`
   handles where the C functions need them and cast their raw pointers to the
   ABI-identical types the `-sys` crate declares.
4. Wire a `*_BUILD_DIR` environment variable in wisp's `.cargo/config.toml`
   and add the safe crate to the workspace dependencies.

flux-text's binding (`flux/text/bindings/rust/`) is the worked example.

## Make wisp's binary find the library at runtime

`wisp-app`'s build script bakes an rpath for each `*_BUILD_DIR` so the binary
loads the freshly built libraries instead of any copy under `/usr/lib`. Add a
new library's build directory there if you introduce one.

## See Also

- [The flux Stack](../explanation/flux-stack.md)
- [ADR-0004: wisp owns the flux-text Rust bindings](../adr/0004-own-flux-text-bindings.md)
- [Setup](../dev/setup.md)
