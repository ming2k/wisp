# Setup

How to create and maintain a working wisp development environment. For the
shortest run path, see the [README](../../README.md); to learn wisp end to
end, follow [Getting Started](../tutorials/01-getting-starting.md).

## Prerequisites

wisp builds in Rust but links the C libraries from the `optics` graphics
stack (a sibling checkout at `../optics`), so it needs both toolchains.

| Dependency | Minimum | Used for |
|------------|---------|----------|
| Rust + Cargo | 1.80 | Building wisp |
| C compiler | GCC ≥ 15 or Clang ≥ 19 | Building optics C libs (C23 with `#embed`) |
| meson | ≥ 1.0 | Configuring the optics C libs |
| ninja | any recent | Compiling the optics C libs |
| Vulkan SDK | 1.3 | flux's backend |
| FreeType, HarfBuzz, Fontconfig, FriBidi | any recent | flux text shaping |
| Wayland client + protocols, xkbcommon | any recent | The editor window (Linux) |

The `optics` checkout is required next to wisp (`../optics`). It contains
three C libraries with their Rust bindings:

| Directory | C library | Rust crate | Role |
|-----------|-----------|------------|------|
| `optics/flux/` | libflux | `flux-rs/crates/flux` | Rendering + text |
| `optics/lens/` | liblens | `lens-rs/crates/lens` | Immediate-mode UI (formerly loom) |
| `optics/iris/` | libiris | `iris-rs/crates/iris` | App toolkit: window, events (formerly weave) |

## Configure

Build the three C libraries in dependency order: flux first (it is a
single library: device, canvas, and text together), then lens against it,
then iris against both.

```bash
# 1. Build flux — Vulkan + canvas + text (-Dtext=true pulls in
#    FreeType/HarfBuzz/Fontconfig/FriBidi for text shaping).
cd ../optics/flux
meson setup build -Dtext=true
meson compile -C build

# 2. Build lens — discovers flux via the standard pkg-config database.
cd ../optics/lens
meson setup build
meson compile -C build

# 3. Build iris — discovers lens + flux the same way.
cd ../optics/iris
meson setup build
meson compile -C build
```

Each library's meson build finds its dependency because the dependency's
`meson-uninstalled/<lib>-uninstalled.pc` is published into the standard
pkg-config search path at configure time.

## Build

From the wisp checkout root:

```bash
cargo build
```

`.cargo/config.toml` sets `FLUX_BUILD_DIR`, `LENS_BUILD_DIR`, and
`IRIS_BUILD_DIR` to the C library `build/` directories under `../optics`
(as relative, force-resolved paths), so each `-sys` build script finds its
C library without any manual environment variables. `wisp-app`'s build
script bakes an rpath to the flux and iris build directories, so the
binary loads the freshly built `.so` files rather than any copy installed
under `/usr/lib`.

## Development Options

| Action | Command |
|--------|---------|
| Run the editor window | `cargo run -p wisp-app` |
| Render a sample note headlessly | `cargo run -p wisp-app -- --png scratch/a.png` |
| Render a note with an embedded image | `cargo run -p wisp-app -- --png-media scratch/b.png` |

See the [CLI Reference](../reference/cli.md) for all arguments.

## Local Dependencies

The optics Rust crate path dependencies are declared in the workspace
`Cargo.toml` and point at `../optics/<lib>-rs/crates/<lib>`. If you
relocate a checkout, update those paths, the `*_BUILD_DIR` values in
`.cargo/config.toml`, and the hardcoded rpath dirs in
`crates/wisp-app/build.rs`.

After changing any optics C headers or meson options, recompile the
relevant `build/` directory; the `-sys` crates regenerate automatically on
the next `cargo build` because their build scripts watch the headers.

## Troubleshooting

| Symptom | First check |
|---------|-------------|
| `missing .../flux-uninstalled.pc` | flux's `build/` was not compiled; rerun the Configure steps |
| `missing .../lens-uninstalled.pc` | lens's `build/` was not compiled |
| `missing .../iris-uninstalled.pc` | iris's `build/` was not compiled |
| `'flux/scene.h' file not found` during bindgen | The flux `build/` is stale; delete and re-run `meson setup` |
| `Package 'flux' has version '0.0.8', required version is '>= 0.1.0'` | A stale system flux is shadowing the freshly-built one; `pkg-config --modversion flux` should show `0.1.0` |
| Window exits immediately with a GPU error | No Vulkan 1.3 device; use `--png` to verify rendering headlessly |
| Text renders as boxes or not at all | flux built without text; rebuild with `-Dtext=true` |

## See Also

- [Testing](testing.md)
- [Project Layout](project-layout.md)
- [The flux Stack](../explanation/flux-stack.md)
