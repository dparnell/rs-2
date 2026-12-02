fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    // A flat image loaded at 0x7C00: the MBR code, then the loader at
    // 0x8400 (file offset 2048).
    println!("cargo:rustc-link-arg=-T{dir}/link.ld");
    println!("cargo:rustc-link-arg=--oformat=binary");
    println!("cargo:rerun-if-changed={dir}/link.ld");
    println!("cargo:rerun-if-changed={dir}/src/stub.S");
}
