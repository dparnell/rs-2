fn main() {
    // DLLs live in the shared arena.
    println!("cargo:rustc-link-arg=--defsym=__image_base=0x17500000");
    // Keep every exported function through --gc-sections.
    let defs = std::fs::read_to_string("exports.def").unwrap();
    for line in defs.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with(';')) {
        // "NAME[=symbol] [@n]" (C++ names hold '@').
        let name = line.rsplit_once(" @").map_or(line, |(n, _)| n);
        let name = name.rsplit('=').next().unwrap().trim();
        println!("cargo:rustc-link-arg=--undefined={name}");
    }
    println!("cargo:rerun-if-changed=exports.def");
}
