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

The `optics` checkout is required next to wisp (`../optics`). It is a single
meson project whose top-level `meson.build` builds all three C libraries via
`subdir()` into one shared `build/` directory, and ships their Rust bindings
under `bindings/`:

| Directory | C library | Rust crate | Role |
|-----------|-----------|------------|------|
| `optics/libs/flux/` | libflux (+ libflux_text) | `flux-rs/crates/flux` | Rendering + text |
| `optics/libs/lens/` | liblens | `lens-rs/crates/lens` | Immediate-mode UI |
| `optics/libs/iris/` | libiris | `iris-rs/crates/iris` | App toolkit: window, events |

## Configure

All three C libraries are part of one meson project, so configure it once at
the repository root (not once per library). `-Dtext=true` pulls in
FreeType/HarfBuzz/Fontconfig/FriBidi for text shaping.

```bash
cd ../optics
meson setup build -Dtext=true
meson compile -C build
```

This produces `libflux.so`, `libflux_text.so`, `liblens.so`, and `libiris.so`
under `build/libs/`, plus their uninstalled pkg-config files under
`build/meson-uninstalled/`. lens and iris each discover their dependency
through those pkg-config files in the same shared build dir.

## Build

From the wisp checkout root:

```bash
cargo build
```

`.cargo/config.toml` sets `FLUX_BUILD_DIR`, `LENS_BUILD_DIR`, and
`IRIS_BUILD_DIR` to the single shared optics build directory
(`../optics/build`), so each `-sys` build script finds its C library without
any manual environment variables. `wisp-app`'s build script bakes an rpath to
the `build/libs/{flux,flux/text,lens,iris}/` subdirectories, so the binary
loads the freshly built `.so` files rather than any copy installed under
`/usr/lib`.

## Development Options

| Action | Command |
|--------|---------|
| Run the editor window | `cargo run -p wisp-app` |
| Render a sample note headlessly | `cargo run -p wisp-app -- --png scratch/a.png` |
| Render a note with an embedded image | `cargo run -p wisp-app -- --png-media scratch/b.png` |

See the [CLI Reference](../reference/cli.md) for all arguments.

## Local Dependencies

The optics Rust bindings are path dependencies declared in the workspace
`Cargo.toml` and point at `../optics/bindings/{flux-rs,lens-rs,iris-rs}/
crates/<lib>`. If you relocate a checkout, update those paths, the
`*_BUILD_DIR` values in `.cargo/config.toml`, and the hardcoded rpath dirs in
`crates/wisp-app/build.rs`.

After changing any optics C headers or meson options, recompile the shared
`build/` directory (`meson compile -C ../optics/build`); the `-sys` crates
regenerate automatically on the next `cargo build` because their build
scripts watch the headers.

## Troubleshooting

| Symptom | First check |
|---------|-------------|
| `missing .../flux-uninstalled.pc` | optics' `build/` was not compiled; run `meson compile -C ../optics/build` |
| `missing .../lens-uninstalled.pc` | optics' `build/` was not compiled (lens .pc lives in the same shared build dir) |
| `missing .../iris-uninstalled.pc` | optics' `build/` was not compiled (iris .pc lives in the same shared build dir) |
| `'flux/scene.h' file not found` during bindgen | The optics `build/` is stale; delete it and re-run `meson setup build -Dtext=true` |
| `Package 'flux' has version '0.0.8', required version is '>= 0.1.0'` | A stale system flux is shadowing the freshly-built one; `pkg-config --modversion flux` should show `0.1.0` |
| Window exits immediately with a GPU error | No Vulkan 1.3 device; use `--png` to verify rendering headlessly |
| Text renders as boxes or not at all | flux built without text; rebuild with `-Dtext=true` |

## See Also

- [Testing](testing.md)
- [Project Layout](project-layout.md)
- [The flux Stack](../explanation/flux-stack.md)
