# Setup

How to create and maintain a working wisp development environment. For the
shortest run path, see the [README](../../README.md); to learn wisp
end to end, follow [Getting Started](../tutorials/01-getting-started.md).

## Prerequisites

wisp builds in Rust but links the flux C libraries, so it needs both
toolchains.

| Dependency | Minimum | Used for |
|------------|---------|----------|
| Rust + Cargo | 1.80 | Building wisp |
| C compiler | GCC ≥ 15 or Clang ≥ 19 | Building flux (C23 with `#embed`) |
| meson | ≥ 1.0 | Configuring flux |
| ninja | any recent | Compiling flux |
| Vulkan SDK | 1.3 | flux-core's backend |
| FreeType, HarfBuzz, Fontconfig, FriBidi | any recent | flux-text shaping |
| Wayland client + protocols, xkbcommon | any recent | The editor window (Linux) |

A sibling `flux` checkout is required next to the wisp checkout (`../flux`).

## Configure

wisp consumes flux through dedicated meson build directories named
`build-rs`, kept separate from flux's own `build/`. Build flux-core first,
then flux-text and flux-ui against it.

```bash
cd ../flux/core
meson setup build-rs -Dexamples=false -Dtests=false
meson compile -C build-rs

cd ../text
PKG_CONFIG_PATH="$PWD/../core/build-rs/meson-uninstalled" \
  meson setup build-rs -Dshaping=fthb
meson compile -C build-rs

cd ../ui
PKG_CONFIG_PATH="$PWD/../core/build-rs/meson-uninstalled:$PWD/../text/build-rs/meson-uninstalled" \
  meson setup build-rs
meson compile -C build-rs
```

The `-Dshaping=fthb` option requires the FreeType/HarfBuzz/Fontconfig/FriBidi
stack; without it flux-text falls back to monospace metrics. Pointing flux-ui's
`PKG_CONFIG_PATH` at the core and text `build-rs` directories makes it link the
same libraries wisp does, rather than building its own copies.

## Build

From the wisp checkout root:

```bash
cargo build
```

`.cargo/config.toml` sets `FLUX_BUILD_DIR`, `FLUX_TEXT_BUILD_DIR`, and
`FLUX_UI_BUILD_DIR` to the `build-rs` directories above (as relative,
force-resolved paths), so the binding build scripts find the flux libraries
without any manual environment variables. `wisp-app`'s build script bakes an
rpath to the same directories, so the binary loads the freshly built
`libflux.so`, `libflux-text.so`, and `libflux-ui.so` rather than any copy
installed under `/usr/lib`.

## Development Options

| Action | Command |
|--------|---------|
| Run the editor window | `cargo run -p wisp-app` |
| Render a sample note headlessly | `cargo run -p wisp-app -- --png scratch/a.png` |
| Render a note with an embedded image | `cargo run -p wisp-app -- --png-media scratch/b.png` |

See the [CLI Reference](../reference/cli.md) for all arguments.

## Local Dependencies

The flux path dependencies are declared in the workspace `Cargo.toml` and
point at `../flux/...`. If you relocate the flux checkout, update those paths
and the two `*_BUILD_DIR` values in `.cargo/config.toml`.

After changing flux's C headers or meson options, recompile the relevant
`build-rs` directory; the binding `-sys` crates regenerate automatically on
the next `cargo build` because their build scripts watch the headers.

## Troubleshooting

| Symptom | First check |
|---------|-------------|
| `missing .../flux-uninstalled.pc` | flux-core's `build-rs` was not compiled; rerun the Configure steps |
| `missing .../flux-text-uninstalled.pc` | flux-text's `build-rs` was not compiled |
| `'flux/scene.h' file not found` during bindgen | The flux `build-rs` is stale; delete and re-run `meson setup` |
| Window exits immediately with a GPU error | No Vulkan 1.3 device or no Wayland session; use `--png` to verify rendering headlessly |
| Text renders as boxes or not at all | flux-text built without the shaping backend; rebuild with `-Dshaping=fthb` |

## See Also

- [Testing](testing.md)
- [Project Layout](project-layout.md)
- [The flux Stack](../explanation/flux-stack.md)
