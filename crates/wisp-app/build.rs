//! Bake an rpath into the wisp binary pointing at the optics build trees,
//! so it loads the freshly built `libflux.so` / `libiris.so` that match the
//! headers the bindings were generated from — rather than any stale copy
//! installed under `/usr/lib`.
//!
//! The meson `.so` files live under `<build>/libs/<lib>/` (the pkg-config
//! `Libs: -L${prefix}/libs/<lib>`), so the rpath must point there, not at the
//! build-dir root. Paths are hardcoded against the optics layout
//! (`../optics/flux`, `../optics/iris`); the iris .so transitively loads
//! libflux, so both rpaths are required even though only iris appears in
//! wisp's link line.
//!
//! ## Release / distributable builds
//!
//! Set `WISP_RELEASE=1` to suppress the dev-tree rpath entirely. Use this when
//! flux + iris have been `meson install`-ed into a system prefix (e.g.
//! `/usr/local`) and the `-sys` crates already resolve them via pkg-config:
//! the resulting binary then finds `libflux*.so` / `libiris.so` through the
//! normal dynamic-loader search path (and a packager can set a fixed install
//! rpath or runpath via their own tooling). This is the mode distributors use;
//! see `docs/dev/release.md`.

fn main() {
    // Release/packaging mode: flux + iris are installed system-wide, so emit
    // no dev-tree rpath and let the loader find them via the standard paths.
    let release = std::env::var("WISP_RELEASE")
        .map(|v| v == "1")
        .unwrap_or(false);
    println!("cargo:rerun-if-env-changed=WISP_RELEASE");
    if release {
        return;
    }

    // Old-style DT_RPATH (not DT_RUNPATH) so it also covers transitive deps
    // (libiris needs liblens needs libflux).
    println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags");
    // Hardcoded against the optics layout documented in
    // `.cargo/config.toml`. If you relocate a checkout, update these together
    // with the *_BUILD_DIR entries there.
    for dir in [
        "../optics/flux/build",
        // libflux_text.so is built under the meson `libs/flux-text/` subdir,
        // not the build root like libflux.so — give it its own rpath.
        "../optics/flux/build/libs/flux-text",
        // liblens.so is a transitive dep of libiris.so but lives in its own
        // build tree; the iris rpath does not cover it.
        "../optics/lens/build/libs/lens",
        "../optics/iris/build/libs/iris",
    ] {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    }
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
}
