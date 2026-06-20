# Setup

How to create and maintain a working wisp development environment. For the
shortest run path, see the [README](../../README.md); to learn wisp end to
end, follow [Getting Started](../tutorials/01-getting-started.md).

## Prerequisites

wisp builds in Rust but links the C libraries from the sibling `flux` and
`loom` checkouts, so it needs both toolchains.

| Dependency | Minimum | Used for |
|------------|---------|----------|
| Rust + Cargo | 1.80 | Building wisp |
| C compiler | GCC ≥ 15 or Clang ≥ 19 | Building flux / loom (C23 with `#embed`) |
| meson | ≥ 1.0 | Configuring flux / loom |
| ninja | any recent | Compiling flux / loom |
| Vulkan SDK | 1.3 | flux's backend |
| FreeType, HarfBuzz, Fontconfig, FriBidi | any recent | flux text shaping |
| Wayland client + protocols, xkbcommon | any recent | The editor window (Linux) |

Sibling `flux` and `loom` checkouts are required next to the wisp checkout
(`../flux`, `../loom`). `loom` is the immediate-mode UI engine that was
formerly `flux-ui` inside the flux monorepo; it was split out for v0.1.

## Configure

wisp consumes flux + loom through their default meson build directories
(`build/`). Build flux first (it is a single library since v0.1: device,
canvas, and text together), then loom against it.

```bash
# 1. Build flux — Vulkan + canvas + text in one library (-Dshaping=fthb
#    pulls in FreeType/HarfBuzz/Fontconfig/FriBidi for text shaping).
cd ../flux
meson setup build -Dshaping=fthb
meson compile -C build

# 2. Build loom — discovers flux via the standard pkg-config database.
cd ../loom
meson setup build
meson compile -C build
```

loom's meson build finds flux because flux's `meson-uninstalled/flux-uninstalled.pc`
is published into the standard pkg-config search path at configure time.

## Build

From the wisp checkout root:

```bash
cargo build
```

`.cargo/config.toml` sets `FLUX_BUILD_DIR` and `LOOM_BUILD_DIR` to the
sibling `build/` directories above (as relative, force-resolved paths), so
each `-sys` build script finds its C library without any manual environment
variables. `wisp-app`'s build script bakes an rpath to the same directories,
so the binary loads the freshly built `libflux.so` / `libloom.so` rather than
any copy installed under `/usr/lib`.

## Development Options

| Action | Command |
|--------|---------|
| Run the editor window | `cargo run -p wisp-app` |
| Render a sample note headlessly | `cargo run -p wisp-app -- --png scratch/a.png` |
| Render a note with an embedded image | `cargo run -p wisp-app -- --png-media scratch/b.png` |

See the [CLI Reference](../reference/cli.md) for all arguments.

## Local Dependencies

The flux and loom path dependencies are declared in the workspace
`Cargo.toml` and point at `../flux/crates/flux` and `../loom/crates/loom`.
If you relocate a checkout, update those paths and the two `*_BUILD_DIR`
values in `.cargo/config.toml`, plus the hardcoded rpath dirs in
`crates/wisp-app/build.rs`.

After changing flux's or loom's C headers or meson options, recompile the
relevant `build/` directory; the `-sys` crates regenerate automatically on
the next `cargo build` because their build scripts watch the headers.

## Troubleshooting

| Symptom | First check |
|---------|-------------|
| `missing .../flux-uninstalled.pc` | flux's `build/` was not compiled; rerun the Configure steps |
| `missing .../loom-uninstalled.pc` | loom's `build/` was not compiled |
| `'flux/scene.h' file not found` during bindgen | The flux `build/` is stale; delete and re-run `meson setup` |
| `Package 'flux' has version '0.0.8', required version is '>= 0.1.0'` | A stale system flux is shadowing the freshly-built one; `pkg-config --modversion flux` should show `0.1.0` |
| Window exits immediately with a GPU error | No Vulkan 1.3 device; use `--png` to verify rendering headlessly |
| Text renders as boxes or not at all | flux built without the shaping backend; rebuild with `-Dshaping=fthb` |

## See Also

- [Testing](testing.md)
- [Project Layout](project-layout.md)
- [The flux Stack](../explanation/flux-stack.md)
