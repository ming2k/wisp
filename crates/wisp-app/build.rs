//! Bake an rpath into the wisp binary pointing at the flux build trees, so it
//! loads the freshly built `libflux.so` / `libflux-text.so` that match the
//! headers the bindings were generated from — rather than any stale copy
//! installed under `/usr/lib`.
//!
//! The meson `.so` files live directly in each build dir (pkg-config
//! `Libs: -L${prefix}`), so the build dir itself is the link/rpath dir. Paths
//! come from the same env vars the binding build scripts use, set in
//! `.cargo/config.toml`.

fn main() {
    // Old-style DT_RPATH (not DT_RUNPATH) so it also covers transitive deps
    // (libflux-text needs libflux).
    println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags");
    for var in ["FLUX_BUILD_DIR", "FLUX_TEXT_BUILD_DIR", "FLUX_UI_BUILD_DIR"] {
        if let Ok(dir) = std::env::var(var) {
            if !dir.is_empty() {
                println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
            }
        }
        println!("cargo:rerun-if-env-changed={var}");
    }
}
