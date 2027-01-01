//! What the build scripts of the 64-bit Win32 DLLs have in common
//! (docs/WIN64.md). The DLLs are userland/w32*'s sources, compiled for
//! x86-64; elf2lx, which resolves `link_name = "MODULE.123"` and makes the
//! exports for the i686 build, has no part in this one. So here:
//!
//! - every such name in the sources becomes an import: an import library
//!   per module;
//! - Windows' x64 convention is the one of `extern "C"` for this target,
//!   and the kernel's calls are System V. The
//!   symbol the sources name is a thunk between the two, whatever the
//!   number of arguments;
//! - exports.extra's lines that are not Rust functions of the same name:
//!   forwarders to W32NTDLL, functions with variable arguments.
//!
//! The assembly goes to `$OUT_DIR/w64.rs`, which each DLL's lib.rs
//! includes for x86-64.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use ar_archive_writer::{COFFShortExport, MachineTypes, write_import_library};

/// Modules called with the System V convention.
const SYSV: &[&str] = &["DOSCALLS", "VIOCALLS", "KBDCALLS", "MSG", "NLS", "SESMGR", "QUECALLS", "RS2API"];
/// 32-bit OS/2 DLLs, called in compatibility mode, with 32-bit arguments;
/// loaded at the first call. (There is a 64-bit PMWIN, but only by name
/// and without the calls the Win32 DLLs use.)
const COMPAT: &[&str] = &["REGISTRY", "PMWIN", "PMGPI", "PMSHAPI", "MDM"];
/// The other 64-bit Win32 DLLs.
const WIN64: fn(&str) -> bool = |m| m.starts_with("W32");

/// `link_name`s of the code for x86-64: those after `// w64: skip` on the
/// line before are not taken. Another DLL's file that one takes in with
/// `#[path]` counts too.
fn scan(dir: &Path, out: &mut BTreeSet<String>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            scan(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            scan_file(&p, out);
        }
    }
}

fn scan_file(p: &Path, out: &mut BTreeSet<String>) {
    println!("cargo:rerun-if-changed={}", p.display());
    let text = std::fs::read_to_string(p).unwrap();
    let mut last = "";
    for line in text.lines() {
        if let Some(n) = line.trim_start().strip_prefix("#[link_name = \"").and_then(|r| r.split('"').next()) {
            if n.contains('.') && !last.contains("w64: skip") {
                out.insert(n.to_string());
            }
        }
        if let Some(n) = line.trim_start().strip_prefix("#[path = \"../../w32").and_then(|r| r.split('"').next()) {
            scan_file(&p.parent().unwrap().join(format!("../../w32{n}")), out);
        }
        last = line;
    }
}

/// A thunk from Windows' convention to System V's: up to 14 arguments.
/// RDI and RSI are the caller's to keep here, and so are XMM6 to XMM15,
/// which the kernel's stubs keep anyway.
fn sysv_thunk(out: &mut String, sym: &str) {
    let frame = 64 + 8;
    let mut l = vec![
        format!(".section .text$w64,\"xr\",one_only,\"{sym}\""),
        format!(".globl \"{sym}\""),
        format!(".def \"{sym}\"; .scl 2; .type 32; .endef"),
        format!(".seh_proc \"{sym}\""),
        format!("\"{sym}\":"),
        "push rdi".into(),
        ".seh_pushreg rdi".into(),
        "push rsi".into(),
        ".seh_pushreg rsi".into(),
        format!("sub rsp, {frame}"),
        format!(".seh_stackalloc {frame}"),
    ];
    l.push(".seh_endprologue".into());
    // Stack arguments from the fifth on: after the frame, two registers,
    // the return address and four home slots.
    let arg = |i: usize| frame + 16 + 8 + i * 8;
    for i in 0..8 {
        l.push(format!("mov rax, [rsp + {}]", arg(6 + i)));
        l.push(format!("mov [rsp + {}], rax", i * 8));
    }
    l.extend([
        "mov rdi, rcx".into(),
        "mov rsi, rdx".into(),
        "mov rdx, r8".into(),
        "mov rcx, r9".into(),
        format!("mov r8, [rsp + {}]", arg(4)),
        format!("mov r9, [rsp + {}]", arg(5)),
        "xor eax, eax".into(),
        format!("call [rip + \"__imp_{sym}\"]"),
    ]);
    l.extend([format!("add rsp, {frame}"), "pop rsi".into(), "pop rdi".into(), "ret".into(), ".seh_endproc".into(), ".text".into()]);
    asm(out, &l);
}

/// A function of a 32-bit DLL: `rs2_w64_compat(name, its address when
/// known, the arguments)` (compat.rs).
fn compat_thunk(out: &mut String, sym: &str) {
    let (module, name) = sym.split_once('.').unwrap();
    let mut l = vec![format!(".globl \"{sym}\""), format!(".def \"{sym}\"; .scl 2; .type 32; .endef"), format!(".seh_proc \"{sym}\""), format!("\"{sym}\":")];
    for (i, r) in ["rcx", "rdx", "r8", "r9"].iter().enumerate() {
        l.push(format!("mov [rsp + {}], {r}", 8 + i * 8));
    }
    l.extend(
        [
            "sub rsp, 40",
            ".seh_stackalloc 40",
            ".seh_endprologue",
            "lea rcx, [rip + 2f]",
            "lea rdx, [rip + 3f]",
            "lea r8, [rsp + 48]",
            "lea r10, [rip + rs2_w64_compat]",
            "call rs2_w64_low",
            "mov eax, eax",
            "add rsp, 40",
            "ret",
            ".seh_endproc",
            ".section .rdata,\"dr\"",
        ]
        .map(String::from),
    );
    l.extend([format!("2: .asciz \"{module}\""), format!(".asciz \"{name}\""), ".data".into(), ".balign 4".into(), "3: .long 0".into(), ".text".into()]);
    asm(out, &l);
}

fn asm(out: &mut String, lines: &[String]) {
    out.push_str("core::arch::global_asm!(\n");
    for l in lines {
        writeln!(out, "    {l:?},").unwrap();
    }
    out.push_str(");\n");
}

/// The build script of `userland-win64/NAME`, whose sources are
/// `userland/NAME/src`.
pub fn run(name: &str) {
    build(name, "userland");
}

/// The same for a DLL whose own sources are in `userland-win64/NAME`: a
/// part of the 32-bit one, some of whose files it takes in by `#[path]`.
pub fn run_part(name: &str) {
    build(name, "userland-win64");
}

fn build(name: &str, dir: &str) {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().to_path_buf();
    let krate = root.join(dir).join(name);
    let mut names = BTreeSet::new();
    scan(&krate.join("src"), &mut names);
    scan(&root.join("userland/os2/src"), &mut names);

    if names.iter().any(|n| COMPAT.contains(&n.split('.').next().unwrap())) {
        // compat.rs's.
        names.extend(["DOSCALLS.2040", "DOSCALLS.321", "DOSCALLS.299", "DOSCALLS.304"].map(String::from));
    }

    let mut code = String::from("// Generated by userland-win64/w64build.\n");
    let mut modules: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut compat = false;
    for n in &names {
        let (module, _) = n.split_once('.').unwrap();
        if COMPAT.contains(&module) {
            compat_thunk(&mut code, n);
            compat = true;
            continue;
        } else if SYSV.contains(&module) {
            sysv_thunk(&mut code, n);
        } else if !WIN64(module) {
            continue;
        }
        modules.entry(module.to_string()).or_default().push(n.clone());
    }
    for (module, names) in &modules {
        // The symbol an import library defines is the whole name; a System
        // V module's is the thunk's, of which the library has only __imp_.
        let sysv = SYSV.contains(&module.as_str());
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
                    data: sysv,
                    private: false,
                    constant: false,
                }
            })
            .collect();
        let mut f = std::fs::File::create(out_dir.join(format!("librs2_{module}.a"))).unwrap();
        write_import_library(&mut f, module, &exports, MachineTypes::AMD64, true, false, &[]).unwrap();
        println!("cargo:rustc-link-lib=dylib=rs2_{module}");
    }
    if compat {
        code.push_str("include!(");
        writeln!(code, "{:?});", root.join("userland-win64/w64build/src/compat.rs").display().to_string()).unwrap();
    }
    if compat {
        slots(&krate, &mut code);
    }
    extra(&krate, &mut code);
    if name == "w32stub" {
        stubs(&krate, &mut code);
    }
    if name != "w32stub" {
        // The sources' DLL entry point, as OS/2 calls it: 0 to begin.
        let ends = if compat { "if reason == 3 { unsafe { rs2_w64_free_low() } }\n    " } else { "" };
        writeln!(
            code,
            "#[unsafe(no_mangle)]\npub extern \"C\" fn DllMain(h: usize, reason: u32, _: usize) -> i32 {{\n    {ends}if reason == 1 {{ (_start(h as u32, 0) != 0) as i32 }} else {{ 1 }}\n}}"
        )
        .unwrap();
    }
    if name != "w32crt" {
        // The compiler makes calls to this of loops that look for a NUL.
        asm(
            &mut code,
            &[".globl wcslen", ".def wcslen; .scl 2; .type 32; .endef", "wcslen:", "xor eax, eax", "2:", "cmp word ptr [rcx + 2*rax], 0", "je 3f", "inc rax", "jmp 2b", "3:", "ret"].map(String::from),
        );
    }
    for lib in ["mingw32", "mingwex", "msvcrt", "kernel32", "user32", "unwind"] {
        std::fs::write(out_dir.join(format!("lib{lib}.a")), b"!<arch>\n").unwrap();
    }
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    std::fs::write(out_dir.join("w64.rs"), code).unwrap();
}

/// Room for a stub of 16 bytes before each exported function (section
/// .hstk, which begins with the place of rs2_w64_low; some exports are not in
/// the lists): xtask's build_win64
/// writes them and has the exports point to them (compat.rs says why).
fn slots(krate: &Path, code: &mut String) {
    let n: usize = ["exports.def", "exports.extra", "exports64.extra"]
        .iter()
        .map(|f| {
            let p = krate.join(f);
            println!("cargo:rerun-if-changed={}", p.display());
            std::fs::read_to_string(p).unwrap_or_default().lines().count()
        })
        .sum();
    asm(
        code,
        &[
            ".section .hstk,\"xr\"".into(),
            ".balign 16".into(),
            ".globl rs2_w64_slots".into(),
            "rs2_w64_slots:".into(),
            ".long rs2_w64_low - rs2_w64_slots".into(),
            ".balign 16".into(),
            format!(".fill {}, 1, 0xcc", 16 * (n + 128)),
            ".section .drectve,\"yni\"".into(),
            ".ascii \" -include:rs2_w64_slots\"".into(),
            ".text".into(),
        ],
    );
}

/// W32STUB's exports.def: every stub under its name ("KERNEL32.Beep").
fn stubs(krate: &Path, code: &mut String) {
    let path = krate.join("exports.def");
    println!("cargo:rerun-if-changed={}", path.display());
    let mut l = vec![".section .drectve,\"yni\"".to_string()];
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        if let Some((name, to)) = line.split_once('=') {
            let to = to.split(' ').next().unwrap();
            l.push(format!(".ascii \" \\\"-export:{name}={to}\\\"\""));
        }
    }
    l.push(".text".into());
    asm(code, &l);
}

/// exports.extra: forwarders, functions with variable arguments, other
/// names for functions (`NAME=__w32t_FUNCTION`) and Windows' ordinals
/// (`NAME @N`). exports64.extra: more lines for this build only.
///
/// The ordinals go to a table the DLL exports as Rs2Ordinals, by which the
/// loader numbers its exports (the linker is given them all by rustc,
/// which has no way to say their numbers): WORD ordinal, the name with its
/// NUL, and so on to an ordinal of 0.
fn extra(krate: &Path, code: &mut String) {
    let mut directives = Vec::new();
    let mut ordinals = Vec::new();
    // W32NTDLL's ordinals, for the forwarders.
    let ntdll = std::fs::read_to_string(krate.join("../w32ntdll/exports.def")).unwrap_or_default();
    let by_ordinal: BTreeMap<&str, &str> = ntdll
        .lines()
        .filter_map(|l| l.split_once('@'))
        .map(|(n, o)| (o.trim(), n.split('=').next().unwrap().trim()))
        .collect();
    for file in ["exports.extra", "exports64.extra"] {
        let path = krate.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        for line in std::fs::read_to_string(&path).unwrap_or_default().lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            let (line, ordinal) = line.rsplit_once(" @").map_or((line, None), |(n, o)| (n.trim(), o.trim().parse::<u16>().ok()));
            if let Some(o) = ordinal {
                ordinals.push(format!(".short {o}"));
                ordinals.push(format!(".asciz \"{}\"", line.split(['=', ' ']).next().unwrap()));
            }
            let Some((name, what)) = line.split_once('=') else { continue };
            if let Some(va) = what.strip_prefix("va ") {
                let (target, k) = va.split_once(' ').unwrap();
                va_thunk(code, name, target, k.trim().parse().unwrap());
                directives.push(format!("-export:{name}=__w64va_{name}"));
            } else if let Some(o) = what.strip_prefix("W32NTDLL.") {
                let to = by_ordinal.get(o).copied().unwrap_or(o);
                directives.push(format!("-export:{name}=W32NTDLL.{to}"));
            } else if let Some(f) = what.strip_prefix("__w32t_") {
                directives.push(format!("-export:{name}={f}"));
            } else if file == "exports64.extra" {
                directives.push(format!("\\\"-export:{name}={what}\\\""));
            }
        }
    }
    if !ordinals.is_empty() {
        let mut l = vec![".section .rdata,\"dr\"".to_string(), ".globl Rs2Ordinals".into(), "Rs2Ordinals:".into()];
        l.append(&mut ordinals);
        l.extend([".short 0", ".text"].map(String::from));
        asm(code, &l);
        directives.push("-export:Rs2Ordinals,data".into());
    }
    if !directives.is_empty() {
        let mut l = vec![".section .drectve,\"yni\"".to_string()];
        l.extend(directives.iter().map(|d| format!(".ascii \" {d}\"")));
        l.push(".text".into());
        asm(code, &l);
    }
}

/// A C function with variable arguments: its first `k` arguments and the
/// address of the rest (a va_list) go to `target`.
fn va_thunk(code: &mut String, name: &str, target: &str, k: usize) {
    const REGS: [&str; 4] = ["rcx", "rdx", "r8", "r9"];
    let sym = format!("__w64va_{name}");
    let mut l = vec![format!(".globl {sym}"), format!(".def {sym}; .scl 2; .type 32; .endef"), format!(".seh_proc {sym}"), format!("{sym}:")];
    for (i, r) in REGS.iter().enumerate() {
        l.push(format!("mov [rsp + {}], {r}", 8 + i * 8));
    }
    l.push("sub rsp, 56".into());
    l.push(".seh_stackalloc 56".into());
    l.push(".seh_endprologue".into());
    let list = 56 + 8 + k * 8;
    if k < 4 {
        l.push(format!("lea {}, [rsp + {list}]", REGS[k]));
    } else {
        for i in 4..k {
            l.push(format!("mov rax, [rsp + {}]", 56 + 8 + i * 8));
            l.push(format!("mov [rsp + {}], rax", i * 8));
        }
        l.push(format!("lea rax, [rsp + {list}]"));
        l.push(format!("mov [rsp + {}], rax", k * 8));
    }
    l.extend([format!("call {target}"), "add rsp, 56".into(), "ret".into(), ".seh_endproc".into()]);
    asm(code, &l);
}
