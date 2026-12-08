use std::path::Path;
use std::process::Command;

fn main() {
    // DLLs live in the shared arena.
    println!("cargo:rustc-link-arg=--defsym=__image_base=0x12100000");
    // Keep every exported function through --gc-sections.
    let defs = std::fs::read_to_string("exports.def").unwrap();
    for line in defs.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with(';')) {
        let name = line.split('@').next().unwrap().trim();
        let name = name.rsplit('=').next().unwrap().trim();
        println!("cargo:rustc-link-arg=--undefined={name}");
    }
    println!("cargo:rerun-if-changed=exports.def");

    // SQLite (sqlite/sqlite3.c, the amalgamation) and its rs2 VFS
    // (sqlite/rs2.c): clang for i686, freestanding, with the few headers
    // in sqlite/include; the options are in sqlite/flags.txt.
    let out = std::env::var("OUT_DIR").unwrap();
    let flags: Vec<String> = std::fs::read_to_string("sqlite/flags.txt").unwrap().lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
    let res = Command::new("clang").arg("-print-resource-dir").output().expect("clang");
    let res = String::from_utf8(res.stdout).unwrap().trim().to_string();
    for src in ["sqlite3", "rs2"] {
        let obj = Path::new(&out).join(format!("{src}.o"));
        let ok = Command::new("clang")
            .args(["--target=i686-unknown-linux-gnu", "-ffreestanding", "-fno-stack-protector", "-fno-pic", "-fno-asynchronous-unwind-tables", "-ffunction-sections", "-fdata-sections", "-Os", "-nostdinc"])
            .arg("-isystem")
            .arg(format!("{res}/include"))
            .args(["-Isqlite/include", "-Isqlite"])
            .args(&flags)
            .arg("-c")
            .arg(format!("sqlite/{src}.c"))
            .arg("-o")
            .arg(&obj)
            .status()
            .expect("clang")
            .success();
        assert!(ok, "compiling sqlite/{src}.c");
        println!("cargo:rustc-link-arg={}", obj.display());
        println!("cargo:rerun-if-changed=sqlite/{src}.c");
    }
    println!("cargo:rerun-if-changed=sqlite/flags.txt");
    println!("cargo:rerun-if-changed=sqlite/include");
}
