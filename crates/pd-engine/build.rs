//! The GNU toolchain has no import library for shlwapi, which the dashboard
//! needs. `tools/setup-gnu-shim.ps1` generates one; tell the linker where it is.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let shim = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/gnu-shim");
        println!("cargo:rustc-link-search=native={}", shim.display());
    }
}
