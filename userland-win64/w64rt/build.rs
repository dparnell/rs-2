//! Import libraries for the names the sources use, as elf2lx resolves them
//! in the 32-bit DLLs: an extern item with `link_name = "MODULE.123"` or
//! `"MODULE.Name"` is an import of that module by ordinal or name.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ar_archive_writer::{COFFShortExport, MachineTypes, write_import_library};

fn scan(dir: &Path, out: &mut BTreeMap<String, BTreeSet<String>>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "target") {
                scan(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") && p.file_name().is_some_and(|n| n != "build.rs") {
            let text = std::fs::read_to_string(&p).unwrap();
            for part in text.split("link_name = \"").skip(1) {
                if let Some((module, _)) = part.split('"').next().and_then(|n| n.split_once('.')) {
                    out.entry(module.into()).or_default().insert(part.split('"').next().unwrap().into());
                }
            }
        }
    }
}

fn main() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut modules = BTreeMap::new();
    for e in std::fs::read_dir(root).unwrap().flatten() {
        let src = e.path().join("src");
        if src.is_dir() && e.file_name() != "target" {
            println!("cargo:rerun-if-changed={}", src.display());
            scan(&src, &mut modules);
        }
    }
    for (module, names) in &modules {
        let exports: Vec<COFFShortExport> = names
            .iter()
            .map(|symbol| {
                let what = &symbol[module.len() + 1..];
                let ordinal = what.parse::<u16>().ok();
                COFFShortExport {
                    name: symbol.clone(),
                    ext_name: None,
                    symbol_name: None,
                    import_name: None,
                    export_as: ordinal.is_none().then(|| what.to_string()),
                    ordinal: ordinal.unwrap_or(0),
                    noname: ordinal.is_some(),
                    data: false,
                    private: false,
                    constant: false,
                }
            })
            .collect();
        let mut f = std::fs::File::create(out.join(format!("librs2_{module}.a"))).unwrap();
        write_import_library(&mut f, module, &exports, MachineTypes::AMD64, true, false, &[]).unwrap();
        println!("cargo:rustc-link-lib=dylib=rs2_{module}");
    }
    for lib in ["mingw32", "mingwex", "msvcrt", "kernel32", "user32", "unwind"] {
        std::fs::write(out.join(format!("lib{lib}.a")), b"!<arch>\n").unwrap();
    }
    println!("cargo:rustc-link-search=native={}", out.display());
}
