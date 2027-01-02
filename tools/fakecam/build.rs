//! QEMU on macOS asks for a libusb of compatibility version 7.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|o| o == "macos") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-compatibility_version,7.0.0,-current_version,7.0.0");
    }
}
