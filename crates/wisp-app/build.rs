//! Bake an rpath into the wisp binary pointing at the optics build tree,
//! so it loads the freshly built `libflux.so` / `liblens.so` / `libiris.so`
//! that match the headers the bindings were generated from — rather than any
//! stale copy installed under `/usr/lib`.
//!
//! The three C libraries share a single meson build directory
//! (`../optics/build`); each `.so` lives under `build/libs/<lib>/`
//! (the pkg-config `Libs: -L${prefix}/libs/<lib>`), with `libflux_text.so`
//! one level deeper under `build/libs/flux/text/`. The rpath must point at
//! those subdirs, not at the build-dir root. wisp links only `libiris`, but
//! all four dirs are listed for robustness (the `.so`s carry their own
//! `$ORIGIN`-relative RUNPATH that already resolves the transitive chain).
//!
//! ## Release / distributable builds
//!
//! Set `WISP_RELEASE=1` to suppress the dev-tree rpath entirely. Use this when
//! flux + lens + iris have been `meson install`-ed into a system prefix (e.g.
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
    // (libiris needs liblens needs libflux needs libflux_text).
    println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags");
    // Hardcoded against the optics layout documented in
    // `.cargo/config.toml` (single shared build dir at `../optics/build`).
    // If you relocate a checkout, update these together with the
    // `*_BUILD_DIR` entries there.
    for dir in [
        "../optics/build/libs/flux",
        // libflux_text.so is built under build/libs/flux/text/, one level
        // deeper than libflux.so — give it its own rpath.
        "../optics/build/libs/flux/text",
        "../optics/build/libs/lens",
        "../optics/build/libs/iris",
    ] {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    }
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
}
