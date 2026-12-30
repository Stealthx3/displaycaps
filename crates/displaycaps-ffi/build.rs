// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-ffi/build.rs; renamed for
// DisplayCaps. The Linux target check follows AudioCaps `main` (e7a7113); the `soname` feature is
// DisplayCaps' own (refinement C-01).
//! Sets the shared library's soname to `libdisplaycaps.so.<ABI major>`.
//!
//! Cargo hands a dependency's `rustc-cdylib-link-arg` on to every cdylib that links it, so a
//! library that bundles this crate would get our soname too. The `soname` feature (on by default)
//! lets such a library turn it off with `default-features = false`.

fn main() {
    // Keep in step with DC_ABI_VERSION in src/lib.rs. The target, not the host, decides.
    let soname = std::env::var_os("CARGO_FEATURE_SONAME").is_some();
    if soname && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libdisplaycaps.so.1");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
