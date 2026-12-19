//! The resources: the program's icon (crates/pmwin's appicons) as POINTER 1.
fn main() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let icon = out.join("web64.ico");
    std::fs::write(&icon, pmwin::appicons::icon_file("WEB").unwrap()).unwrap();
    let rc = out.join("web64.rc");
    std::fs::write(&rc, format!("ICON 1 \"{}\"\n", icon.display())).unwrap();
    std::fs::write(out.join("resources.bin"), os2_rc::host::compile_table64(&rc).unwrap_or_else(|e| panic!("{e}"))).unwrap();
    println!("cargo:rerun-if-changed=build.rs");
}
