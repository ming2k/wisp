//! Bake an rpath into the wisp binary pointing at the flux + loom build trees,
//! so it loads the freshly built `libflux.so` / `libloom.so` that match the
//! headers the bindings were generated from — rather than any stale copy
//! installed under `/usr/lib`.
//!
//! The meson `.so` files live under `<build>/libs/<lib>/` (the pkg-config
//! `Libs: -L${prefix}/libs/<lib>`), so the rpath must point there, not at the
//! build-dir root. Paths are hardcoded against the sibling-repo layout
//! (`../flux`, `../loom`); the loom .so transitively loads libflux, so both
//! rpaths are required even though only loom appears in wisp's link line.
//!
//! ## Release / distributable builds
//!
//! Set `WISP_RELEASE=1` to suppress the dev-tree rpath entirely. Use this when
//! flux + loom have been `meson install`-ed into a system prefix (e.g.
//! `/usr/local`) and the `-sys` crates already resolve them via pkg-config:
//! the resulting binary then finds `libflux*.so` / `libloom.so` through the
//! normal dynamic-loader search path (and a packager can set a fixed install
//! rpath or runpath via their own tooling). This is the mode distributors use;
//! see `docs/dev/release.md`.

fn main() {
    // Release/packaging mode: flux + loom are installed system-wide, so emit
    // no dev-tree rpath and let the loader find them via the standard paths.
    let release = std::env::var("WISP_RELEASE")
        .map(|v| v == "1")
        .unwrap_or(false);
    println!("cargo:rerun-if-env-changed=WISP_RELEASE");
    if release {
        return;
    }

    // Old-style DT_RPATH (not DT_RUNPATH) so it also covers transitive deps
    // (libloom needs libflux; libweave needs both).
    println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags");
    // Hardcoded against the sibling-repo layout documented in
    // `.cargo/config.toml`. If you relocate a checkout, update these together
    // with the *_BUILD_DIR entries there.
    for dir in [
        "../flux/build",
        "../loom/build/libs/loom",
        "../weave/build/libs/weave",
    ] {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    }
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
}
