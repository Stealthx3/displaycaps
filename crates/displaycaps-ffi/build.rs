// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.2.0 crates/audiocaps-ffi/build.rs; renamed for DisplayCaps.
//! Sets the shared library's soname to `libdisplaycaps.so.<ABI major>` on Linux. Windows has no
//! soname: the DLL is `displaycaps.dll`, with its version in `dc_version()`.

fn main() {
    // Keep in step with DC_ABI_VERSION in src/lib.rs. The target, not the host, decides.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libdisplaycaps.so.1");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
