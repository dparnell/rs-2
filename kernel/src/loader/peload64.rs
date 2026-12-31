//! Loading 64-bit Windows modules (PE32+, docs/WIN64.md).
//!
//! As peload.rs does for PE32: a module is one object, a program in its
//! process's private arena, a DLL in the shared arena as instance data.
//! What differs:
//!
//! - its imports are 64-bit modules (`load_for64`): the system DLLs' names
//!   map to the same rs2 DLLs, whose 64-bit builds are PE files in
//!   `\RS2\DLL64`. Those import the kernel (DOSCALLS, RS2API) and 64-bit
//!   ELF DLLs (PMWIN) by module and ordinal like any other DLL, with the
//!   System V convention;
//! - everything goes below 4 GB, where the kernel's 32-bit calls and PM
//!   can reach it. Compilers link programs at 0x140000000 but nearly
//!   always with relocations; one without them does not load yet.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use os2_exe::pe;

use super::peload::{self, forwarder, s, NTDLL};
use super::{err, Export, Format, ImportBy, Imports, Module, Object, Pending, Start, Target};
use crate::vm::{self, pag, AddressSpace, SegKind, TILE};

/// Is this a PE32+ file for x86-64? (Its first bytes will do, as far as
/// the optional header's magic.)
pub fn is_pe64(data: &[u8]) -> bool {
    let u16_at = |o: usize| data.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let Some(at) = data.get(0x3c..0x40).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize) else { return false };
    data.starts_with(b"MZ")
        && at < 1 << 24
        && data.get(at..at + 4) == Some(b"PE\0\0")
        && u16_at(at + 4) == Some(pe::MACHINE_AMD64)
        && u16_at(at + 24) == Some(pe::MAGIC_PE32_PLUS)
}

/// Where an import of DLL `dll` by the module at `path` is loaded from.
fn load_name(path: &str, dll: &str) -> String {
    let mapped = super::win32_import(dll);
    if !mapped.eq_ignore_ascii_case(&super::module_name(dll)) {
        // A system DLL there is no 64-bit code for yet: all its functions
        // are polite stubs.
        if mapped.starts_with("W32") && !crate::fs::exists(&alloc::format!("C:\\RS2\\DLL64\\{mapped}.DLL")) {
            return String::from(super::STUB_DLL);
        }
        return mapped;
    }
    let own = path.to_ascii_uppercase().contains("\\DLL64\\");
    // The one the process has, wherever it came from (Java's jvm.dll is in
    // a directory of its own, and java.dll imports it by name).
    if let Some(m) = super::find_in_process(&mapped).filter(|m| !own && m.format == Format::Pe64) {
        return if m.specific { m.path.clone() } else { mapped };
    }
    let folder = |p: &str| String::from(&p[..p.rfind('\\').map_or(0, |i| i + 1)]);
    let file = if dll.contains('.') { dll.to_string() } else { alloc::format!("{dll}.DLL") };
    let program = crate::task::sched::current_opt().and_then(|t| t.process()).map(|p| p.exe()).filter(|m| m.format == Format::Pe64);
    for dir in [Some(folder(path)), program.map(|m| folder(&m.path))].into_iter().flatten() {
        let f = alloc::format!("{dir}{file}");
        if !own && !dir.is_empty() && crate::fs::exists(&f) {
            return f;
        }
    }
    // Not along the LIBPATH: in the system directory, the Windows
    // directory and along the PATH, as peload does for 32-bit programs.
    if !matches!(crate::fs::find_module64(&file, None), Ok(_)) {
        for d in peload::windows_dirs("SYSTEM64") {
            let f = alloc::format!("{d}\\{file}");
            let mut b = [0u8; 4096];
            if crate::fs::read_at(&f, 0, &mut b).is_ok_and(|n| is_pe64(&b[..n])) {
                return f.to_ascii_uppercase();
            }
        }
    }
    mapped
}

pub fn load(path: &str, data: Arc<[u8]>, header: usize, dll: bool, specific: bool, mut space: Option<&mut AddressSpace>) -> Result<Arc<Module>, u32> {
    let bad = |what: &str, e: os2_exe::Error| {
        crate::trace!("loader: {path}: {what}: {e}");
        err::BAD_EXE_FORMAT
    };
    let m = pe::Module::parse(&data, header).map_err(|e| bad("header", e))?;
    let h = &m.header;
    if h.machine != pe::MACHINE_AMD64 || !h.is_plus() {
        return Err(err::BAD_EXE_FORMAT);
    }
    if h.is_dll() != dll {
        return Err(err::INVALID_MODULETYPE);
    }
    let mut img = super::zeroed(m.image_size_below(h.image_size))?;
    m.fill_image(&mut img);
    // A program's sections of more than 4 MB, which the file system left in
    // the file (fs::compact_pe).
    peload::fill_streamed(path, &peload::streamed_sections(path, &m), &mut img)?;
    let size = h.image_size.checked_next_multiple_of(0x1000).ok_or(err::BAD_EXE_FORMAT)?;
    let relocs = m.relocations().map_err(|e| bad("relocations", e))?;

    let preferred = h.image_base;
    let base = if h.relocs_stripped() {
        crate::println!("loader: {path}: no relocations, and its base {preferred:#x} is not supported yet");
        return Err(err::BAD_EXE_FORMAT);
    } else if dll {
        let high = (size as u64 >= super::LARGE).then(|| vm::reserve_shared_high(size)).flatten();
        high.or_else(|| vm::reserve_shared(size, None)).or_else(|| vm::reserve_shared_high(size)).ok_or(err::NOT_ENOUGH_MEMORY)?
    } else {
        let sp = space.as_deref_mut().ok_or(err::BAD_EXE_FORMAT)?;
        // A large one (Rust's of today have 200 MB and more) goes above
        // 512 MB: below, it would leave the shared arena, and so
        // Presentation Manager, no room.
        let mut b = vm::ARENA_START;
        if size > vm::SHARED_FLOOR && vm::has_high() {
            let high = (vm::HIGH_BASE..vm::high_private_top()).step_by(TILE as usize).find(|&b| sp.is_free(b, size));
            b = high.unwrap_or(b);
        }
        while !sp.is_free(b, size) {
            b += TILE;
            if b.checked_add(size).is_none_or(|e| e > vm::SHARED_FLOOR) {
                return Err(err::NOT_ENOUGH_MEMORY);
            }
        }
        b
    };
    pe::relocate(&mut img, &relocs, (base as u64).wrapping_sub(preferred));
    // The image's own header says where it is.
    if let Some(b) = img.get_mut(header + 24 + 24..header + 24 + 32) {
        b.copy_from_slice(&(base as u64).to_le_bytes());
    }
    if crate::api::tracing() {
        crate::trace!("    {path}: 64-bit PE image at {base:#x} ({size:#x} bytes, preferred {preferred:#x})");
    }

    let own = super::module_name(path);
    let ex = m.exports().map_err(|e| bad("exports", e))?;
    let mut exports = Vec::new();
    let mut names = BTreeMap::new();
    if !ex.entries.is_empty() {
        exports.resize((ex.base as usize + ex.entries.len()).saturating_sub(1), Export::None);
        for (i, e) in ex.entries.iter().enumerate() {
            let ord = ex.base as usize + i;
            if ord == 0 {
                continue;
            }
            exports[ord - 1] = match e {
                None => Export::None,
                Some(pe::Export::Rva(rva)) => Export::At(Target::flat32(base.wrapping_add(*rva), true)),
                Some(pe::Export::Forward(f)) => forwarder(f),
            };
        }
        for (n, i) in &ex.names {
            let ord = ex.base + *i as u32;
            if ord != 0 && ord <= u16::MAX as u32 {
                names.insert(s(n), ord as u16);
            }
        }
    }

    if let Some(Export::At(t)) = names.get("Rs2Ordinals").and_then(|&o| exports.get(o as usize - 1)) {
        let at = t.flat.wrapping_sub(base) as usize;
        renumber(img.get(at..).unwrap_or(&[]), &mut exports, &mut names);
    }

    let imports_pe = m.imports().map_err(|e| bad("import table", e))?;
    let mut load_names: Vec<String> = imports_pe.iter().map(|i| load_name(path, &s(i.dll))).collect();
    if !dll && !load_names.iter().any(|n| n.eq_ignore_ascii_case(NTDLL)) {
        load_names.push(String::from(NTDLL));
    }
    let _pending = dll.then(|| Pending::add(&own, path, specific, &exports, &names));
    let mut imports = Imports::load_with(&own, &load_names, |n| super::load_for64(n, None)).inspect_err(|_| {
        crate::trace!("loader: {path}: an imported module did not load");
    })?;
    for e in &exports {
        if let Export::ForwardOrdinal { module, .. } | Export::ForwardName { module, .. } = e {
            if !imports.has(module) && !Pending::has(module) {
                if let Ok(d) = super::load_for64(module, None) {
                    imports.push(d);
                }
            }
        }
    }
    let mut missing = 0;
    for (mi, imp) in imports_pe.iter().enumerate() {
        for (slot, by) in &imp.entries {
            let dll = s(imp.dll);
            let stubbed = load_names[mi].eq_ignore_ascii_case(super::STUB_DLL);
            // The function's name: OLEAUT32's are mostly imported by
            // number, which the 64-bit W32OLE's exports do not have.
            let name = match by {
                pe::ImportBy::Name { name, .. } => Some(s(name)),
                pe::ImportBy::Ordinal(o) => peload::oleaut32_name(&dll, *o as u32).map(String::from),
            };
            let mut t = match by {
                _ if stubbed => Err(err::PROC_NOT_FOUND),
                pe::ImportBy::Ordinal(_) if name.is_some() => imports.target(mi as u16 + 1, ImportBy::Name(name.as_deref().unwrap_or(""))),
                pe::ImportBy::Ordinal(o) => imports.target(mi as u16 + 1, ImportBy::Ordinal(*o as u32)),
                pe::ImportBy::Name { name, .. } => imports.target(mi as u16 + 1, ImportBy::Name(&s(name))),
            };
            if let (Err(_), Some(name)) = (&t, &name) {
                // As peload.rs: NTDLL's C functions are W32CRT's, and what
                // a system DLL lacks is a polite stub.
                if super::module_name(&dll) == "NTDLL" {
                    t = peload::crt(&mut imports, name, |n| super::load_for64(n, None));
                }
                if t.is_err() && super::win32_system(&dll) {
                    t = peload::stub(&mut imports, &dll, name, |n| super::load_for64(n, None));
                    if t.is_ok() && !stubbed {
                        crate::trace!("loader: {path}: import {dll}.{name} is a stub");
                    }
                }
            }
            match t {
                Ok(t) => {
                    if let Some(b) = img.get_mut(*slot as usize..*slot as usize + 8) {
                        b.copy_from_slice(&(t.flat as u64).to_le_bytes());
                    }
                }
                Err(_) => {
                    let what = match by {
                        pe::ImportBy::Ordinal(o) => alloc::format!("#{o}"),
                        pe::ImportBy::Name { name, .. } => s(name),
                    };
                    crate::trace!("loader: {path}: import {}.{what} not found (in 64-bit {})", s(imp.dll), load_names[mi]);
                    missing += 1;
                }
            }
        }
    }
    if missing != 0 {
        super::set_fail(&load_names.first().cloned().unwrap_or_default());
        return Err(err::PROC_NOT_FOUND);
    }

    let prot = pag::READ | pag::WRITE | pag::EXECUTE;
    let mut obj = Object { base, size, prot, seg: SegKind::Data, is16: false, code: true, limit: None, shared: None, pristine: None };
    if dll {
        obj.pristine = Some(Arc::new(img));
    } else {
        let sp = space.as_deref_mut().ok_or(err::BAD_EXE_FORMAT)?;
        sp.alloc(size, prot | pag::COMMIT, SegKind::Data, Some(base)).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
        if !sp.poke_bytes(base, &img) {
            return Err(err::NOT_ENOUGH_MEMORY);
        }
    }
    let start = (!dll && h.entry != 0).then(|| Start { entry: Target::flat32(base.wrapping_add(h.entry), true), ..Default::default() });
    let app_type = if h.subsystem == pe::subsystem::WINDOWS_GUI { 3 } else { 2 };
    Ok(Arc::new(Module {
        hmte: super::alloc_hmte(),
        name: own,
        path: path.to_string(),
        specific,
        format: Format::Pe64,
        is_dll: dll,
        is16: false,
        app_type,
        objects: alloc::vec![obj],
        exports,
        names,
        imports: imports.modules(),
        cyclic: crate::sync::SpinLock::new(Vec::new()),
        start,
        init: None,
        per_process_init: false,
        per_process_term: false,
        global_init_done: core::sync::atomic::AtomicBool::new(true),
        tls: Default::default(),
        image: Some(data.clone()),
        file_sum: None,
    }))
}

/// Give the exports of one of rs2's 64-bit Win32 DLLs Windows' ordinals,
/// from the table it exports as Rs2Ordinals (userland-win64/w64build):
/// WORD ordinal, the name with its NUL, and so on to an ordinal of 0. The
/// others go after them: a program never gets a wrong function by number.
fn renumber(table: &[u8], exports: &mut Vec<Export>, names: &mut BTreeMap<String, u16>) {
    let mut list = Vec::new();
    let mut p = table;
    while let [a, b, rest @ ..] = p {
        let ord = u16::from_le_bytes([*a, *b]);
        let Some(n) = rest.iter().position(|&c| c == 0).filter(|_| ord != 0) else { break };
        list.push((ord, &rest[..n]));
        p = &rest[n + 1..];
    }
    let first = list.iter().map(|l| l.0 as usize).max().unwrap_or(0);
    if first + exports.len() > u16::MAX as usize {
        return;
    }
    let mut all: Vec<Export> = (0..first).map(|_| Export::None).collect();
    all.append(exports);
    for o in names.values_mut() {
        *o += first as u16;
    }
    for (ord, name) in list {
        if let Some(o) = names.get_mut(&s(name)) {
            all.swap(ord as usize - 1, *o as usize - 1);
            *o = ord;
        }
    }
    *exports = all;
}
