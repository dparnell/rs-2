//! Loading 32-bit Windows modules (PE32) for rs2's Win32 layer
//! (docs/WIN32.md).
//!
//! A PE module is mapped as one object: its headers and sections at their
//! RVAs from the base, read, write and execute. A program goes into its
//! process's private arena at its preferred base (most are linked at
//! 0x400000, many without relocations); a DLL goes into the shared arena
//! like an LX DLL, but all of it is per-process instance data (each
//! process gets its own copy of the relocated, bound image), as sections
//! need not start on the 64 KB boundaries the arena's objects have.
//!
//! Imports are bound here: the system DLLs' names map to rs2's Win32 DLLs
//! ([`super::win32_import`]: KERNEL32 is W32KERN, an LX DLL exporting
//! Windows' names), any other DLL is looked for in the program's
//! directory, then along the LIBPATH. A program also gets W32NTDLL, whose
//! start routine runs the DLLs' entry points and then the program's
//! (task/process.rs). DLL entry points (DllMain) and TLS are W32NTDLL's
//! business: the kernel runs no initialisation for a PE module.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use os2_exe::pe;

use super::{err, Export, Format, ImportBy, Imports, Module, Object, Pending, Start, Target};
use crate::vm::{self, pag, AddressSpace, SegKind, PAGE, TILE};

pub(super) fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The module W32NTDLL, which every Win32 program gets.
pub const NTDLL: &str = "W32NTDLL";

/// Where an import of the PE module at `path` of DLL `dll` is loaded
/// from: an rs2 Win32 DLL, the program's directory, or by name (LIBPATH).
fn load_name(path: &str, dll: &str) -> String {
    let mut mapped = super::win32_import(dll);
    // A system DLL that a program installs, when it is there (MAPI32:
    // Outlook's NEWPROF.EXE imports Office's MAPI32.DLL by ordinal), else
    // rs2's.
    let fallback = super::prefer_installed(dll);
    let installed = fallback.is_some();
    if installed {
        mapped = super::module_name(dll);
    }
    if !installed && !mapped.eq_ignore_ascii_case(&super::module_name(dll)) {
        return mapped;
    }
    let dir = &path[..path.rfind('\\').map_or(0, |i| i + 1)];
    let file = if dll.contains('.') { dll.to_string() } else { alloc::format!("{dll}.DLL") };
    // An installed system DLL is looked for by Windows' order whatever
    // else is loaded (rs2's modules are system-wide, Windows' per
    // process): one of that name loaded by its path elsewhere (Outlook's
    // SYSTEM32\MAPI32.DLL) is not found by name, and the LIBPATH's "."
    // gave NEWPROF Office 97's from the Windows directory. A load by path
    // shares the module of the same file.
    // (A C runtime must be the process's one, though.)
    if !installed || mapped.starts_with("MSVC") {
        // The process's own one, wherever it came from.
        if let Some(m) = super::find_in_process(&mapped) {
            return if m.specific { m.path.clone() } else { mapped };
        }
    }
    if !dir.is_empty() {
        let f = alloc::format!("{dir}{file}");
        if crate::fs::exists(&f) {
            return f;
        }
    }
    // Not loaded and not on the LIBPATH: in the system directory
    // (SYSTEM32 in the Windows directory), the Windows directory, then
    // along the PATH, as Windows looks (Delphi's
    // RTL70.BPL, which its installer puts in the system directory;
    // QTINTF70.DLL, the BPLs in Projects\Bpl). The Windows directory is
    // the one WINDIR or SystemRoot names, else C:\WIN32 (as W32KERN's
    // GetSystemDirectory). The environment is the program's: at exec the
    // one it is given (VCVARS32.BAT's PATH is where CL.EXE's
    // MSPDB100.DLL is).
    // (A system DLL that is installed goes by Windows' order alone: the
    // LIBPATH's "." found Office 97's MAPI32 in the Windows directory,
    // NEWPROF's current one, before Office 2000's in SYSTEM32.)
    if installed || !crate::fs::on_libpath(&file) {
        for d in windows_dirs("SYSTEM32") {
            let f = alloc::format!("{d}\\{file}");
            if crate::fs::exists(&f) {
                return f.to_ascii_uppercase();
            }
        }
    }
    fallback.map_or(mapped, String::from)
}

/// The directories Windows looks for a DLL in: the system directory
/// (`system` in the Windows directory), the Windows directory, the PATH's.
pub fn windows_dirs(system: &str) -> Vec<String> {
    let p = crate::task::sched::current_opt().and_then(|t| t.process());
    let var = |n: &str| match super::exec_env_var(n) {
        Some(v) => v,
        None => p.as_ref().and_then(|p| p.env_var(n)),
    };
    let windir = var("WINDIR").or_else(|| var("SystemRoot")).filter(|w| w.as_bytes().get(1) == Some(&b':')).unwrap_or_else(|| "C:\\WIN32".into());
    let sysdir = alloc::format!("{}\\{system}", windir.trim_end_matches('\\'));
    let path = var("PATH").unwrap_or_default();
    [sysdir.as_str(), windir.as_str()].into_iter().chain(path.split(';')).map(|d| d.trim_end_matches('\\')).filter(|d| !d.is_empty()).map(String::from).collect()
}

pub fn load(
    path: &str,
    data: Arc<[u8]>,
    header: usize,
    dll: bool,
    specific: bool,
    mut space: Option<&mut AddressSpace>,
) -> Result<Arc<Module>, u32> {
    // A file with a PE signature that is not a PE32 image is not an
    // executable rs2 knows (as OS/2 says of every PE file).
    let m = pe::Module::parse(&data, header).map_err(|e| {
        crate::trace!("loader: {path}: {e}");
        err::INVALID_EXE_SIGNATURE
    })?;
    let h = &m.header;
    if h.machine != pe::MACHINE_I386 {
        crate::trace!("loader: {path}: PE machine {:#x} is not i386", h.machine);
        return Err(err::BAD_EXE_FORMAT);
    }
    if h.is_dll() != dll {
        return Err(err::INVALID_MODULETYPE);
    }
    // Sections the file system left in the file (see fs::load_module_file):
    // the image is built below the first, they are read in when placed.
    let mut streamed = if dll { Vec::new() } else { streamed_sections(path, &m) };
    let cut = streamed.iter().map(|s| s.0).min().unwrap_or(h.image_size);
    let mut img = super::zeroed(m.image_size_below(cut))?;
    m.fill_image(&mut img);
    let size = (h.image_size as usize).next_multiple_of(0x1000) as u32;
    let relocs = m.relocations().map_err(|_| err::BAD_EXE_FORMAT)?;
    // A DLL without code (no entry point, imports or TLS: odbcint.dll,
    // ODBC's resources, based at 0x4a00000 with its relocations stripped)
    // has nothing that depends on where it is, and can go anywhere.
    let codeless = dll
        && h.entry == 0
        && m.imports().map_or(false, |i| i.is_empty())
        && m.tls().map_or(false, |t| t.is_none());
    let movable = (!h.relocs_stripped() && !relocs.is_empty()) || codeless;

    // The base.
    let preferred = h.image_base as u32;
    let base = if dll {
        // A DLL that can move, asking for a base in the window kept for
        // those that cannot (vm::DLL_WINDOW), goes elsewhere: InstallShield
        // loads _ISRES.DLL (relocatable) and then _SETUP.DLL (not), both
        // based at 0x10000000, where Windows moves the second.
        let window = preferred < vm::DLL_WINDOW.1 && preferred.saturating_add(size) > vm::DLL_WINDOW.0;
        // One that can move, asking for a base in the high arenas, goes to
        // the top of the high shared arena: at its base (Borland's
        // CC3260MT.DLL: 0x32600000) it would be the end of every process's
        // high private arena, and Java's heap needs 256 MB of that in one
        // piece.
        let high = movable && (vm::HIGH_BASE..vm::limit()).contains(&preferred);
        let fixed = preferred % TILE == 0 && !(movable && window) && !high;
        let mut at = if high { vm::reserve_shared_high(size) } else { None };
        if fixed {
            at = vm::reserve_shared(size, Some(preferred));
        }
        // One that cannot move: unused DLLs in its way go.
        if at.is_none() && fixed && !movable && super::evict_unused(preferred, preferred.saturating_add(size)) {
            at = vm::reserve_shared(size, Some(preferred));
        }
        match at {
            Some(b) => b,
            None if movable => vm::reserve_shared(size, None).ok_or(err::NOT_ENOUGH_MEMORY)?,
            None => {
                crate::trace!("loader: {path}: its base {preferred:#x} is taken and it has no relocations");
                return Err(err::NOT_ENOUGH_MEMORY);
            }
        }
    } else {
        let sp = space.as_deref_mut().unwrap();
        let below_shared = |b: u32| b.checked_add(size).is_some_and(|e| e <= vm::SHARED_FLOOR);
        // Or in the high private arena: Office 2000's SETUP.EXE is based
        // at 0x30000000 with its relocations stripped.
        let high = |b: u32| vm::has_high() && b >= vm::HIGH_BASE;
        if preferred % TILE == 0 && preferred >= vm::ARENA_START && (below_shared(preferred) || high(preferred)) && sp.is_free(preferred, size) {
            preferred
        } else if movable {
            let mut b = vm::ARENA_START;
            while !sp.is_free(b, size) {
                b += TILE;
                if !below_shared(b) {
                    return Err(err::NOT_ENOUGH_MEMORY);
                }
            }
            b
        } else {
            crate::trace!("loader: {path}: its base {preferred:#x} is not free and it has no relocations");
            return Err(err::NOT_ENOUGH_MEMORY);
        }
    };
    // Relocations, or an import table behind such a section: the image is
    // needed whole after all.
    if !streamed.is_empty() && (base != preferred || m.imports().is_ok_and(|i| i.iter().any(|i| i.entries.iter().any(|e| e.0 >= cut)))) {
        drop(img);
        img = super::zeroed(m.image_size_below(h.image_size))?;
        m.fill_image(&mut img);
        fill_streamed(path, &streamed, &mut img)?;
        streamed.clear();
    }
    if base != preferred {
        pe::relocate(&mut img, &relocs, base.wrapping_sub(preferred) as u64);
        // The image's own header says where it is (GetModuleHandle(NULL)
        // and the PE readers in C runtimes look).
        let at = header + 4 + 20 + 28;
        if let Some(b) = img.get_mut(at..at + 4) {
            b.copy_from_slice(&base.to_le_bytes());
        }
    }
    if crate::api::tracing() {
        crate::trace!("    {path}: PE image at {base:#x} ({size:#x} bytes, preferred {preferred:#x})");
    }

    let own = super::module_name(path);

    // Exports: Windows ordinal n is entry n - base of the table; the
    // module's export list is indexed by ordinal - 1.
    let ex = m.exports().map_err(|_| err::BAD_EXE_FORMAT)?;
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

    // Imports.
    let imports_pe = m.imports().map_err(|e| {
        crate::trace!("loader: {path}: import table: {e}");
        err::BAD_EXE_FORMAT
    })?;
    let mut load_names: Vec<String> = imports_pe.iter().map(|i| load_name(path, &s(i.dll))).collect();
    if !dll && !load_names.iter().any(|n| n.eq_ignore_ascii_case(NTDLL)) {
        load_names.push(String::from(NTDLL));
    }
    let _pending = dll.then(|| Pending::add(&own, path, specific, &exports, &names));
    let mut imports = Imports::load(&own, &load_names).inspect_err(|_| {
        crate::trace!("loader: {path}: an imported module did not load");
    })?;
    for e in &exports {
        if let Export::ForwardOrdinal { module, .. } | Export::ForwardName { module, .. } = e {
            if !imports.has(module) && !Pending::has(module) {
                if let Ok(d) = super::load_global(module) {
                    imports.push(d);
                }
            }
        }
    }
    // A forwarder to a function a system DLL lacks is its stub, as an
    // import of it is (Oracle's ORAUTS.DLL forwards a hundred).
    for (i, e) in ex.entries.iter().enumerate() {
        let (Some(pe::Export::Forward(f)), ord) = (e, ex.base as usize + i) else { continue };
        let f = s(f);
        let Some((dll, name)) = f.rsplit_once('.') else { continue };
        let module = super::win32_import(dll);
        if ord == 0 || name.starts_with('#') || !super::win32_system(dll) || Pending::has(&super::module_name(&module)) {
            continue;
        }
        if super::load_global(&module).and_then(|m| m.resolve_name(name, 0)).is_err() {
            if let Ok(t) = stub(&mut imports, dll, name, super::load_global) {
                crate::trace!("loader: {path}: {f}, forwarded to, is a stub");
                exports[ord - 1] = Export::At(t);
            }
        }
    }
    let mut missing = 0;
    for (mi, imp) in imports_pe.iter().enumerate() {
        for (slot, by) in &imp.entries {
            // W32STUB's own numbers are not the DLL's: an import of a
            // stubbed DLL by number is not found (OLEAUT32's are named
            // below).
            let stubbed = load_names[mi].eq_ignore_ascii_case(super::STUB_DLL);
            let mut t = match by {
                pe::ImportBy::Ordinal(_) if stubbed => Err(err::PROC_NOT_FOUND),
                pe::ImportBy::Ordinal(o) => imports.target(mi as u16 + 1, ImportBy::Ordinal(*o as u32)),
                pe::ImportBy::Name { name, .. } => imports.target(mi as u16 + 1, ImportBy::Name(&s(name))),
            };
            // OLEAUT32 imported by number (MIDAS.DLL does): one W32OLE
            // lacks is its name's stub.
            if let (Err(_), pe::ImportBy::Ordinal(o)) = (&t, by) {
                let dll = s(imp.dll);
                if let Some(name) = oleaut32_name(&dll, *o as u32) {
                    t = stub(&mut imports, &dll, name, super::load_global);
                    if t.is_ok() {
                        crate::trace!("loader: {path}: import {dll}.#{o} ({name}) is a stub");
                    }
                }
            }
            // NTDLL's C runtime functions (wcslen, _wcsicmp, sprintf...)
            // are W32CRT's.
            if let (Err(_), pe::ImportBy::Name { name, .. }) = (&t, by) {
                if super::module_name(&s(imp.dll)) == "NTDLL" {
                    t = crt(&mut imports, &s(name), super::load_global);
                }
            }
            // A function a system DLL lacks: W32STUB's polite stub.
            if let (Err(_), pe::ImportBy::Name { name, .. }) = (&t, by) {
                let dll = s(imp.dll);
                if super::win32_system(&dll) {
                    t = stub(&mut imports, &dll, &s(name), super::load_global);
                    // (Every import of a DLL rs2 lacks is a stub: only
                    // those of the DLLs it has are worth a line.)
                    if t.is_ok() && !load_names[mi].eq_ignore_ascii_case(super::STUB_DLL) {
                        crate::trace!("loader: {path}: import {dll}.{} is a stub", s(name));
                    }
                }
            }
            match t {
                Ok(t) => {
                    if let Some(b) = img.get_mut(*slot as usize..*slot as usize + 4) {
                        b.copy_from_slice(&t.flat.to_le_bytes());
                    }
                }
                Err(_) => {
                    let what = match by {
                        pe::ImportBy::Ordinal(o) => alloc::format!("#{o}"),
                        pe::ImportBy::Name { name, .. } => s(name),
                    };
                    crate::trace!("loader: {path}: import {}.{what} not found (in {})", s(imp.dll), load_names[mi]);
                    missing += 1;
                }
            }
        }
    }
    if missing != 0 {
        super::set_fail(&load_names.first().cloned().unwrap_or_default());
        return Err(err::PROC_NOT_FOUND);
    }

    // Place the image.
    let prot = pag::READ | pag::WRITE | pag::EXECUTE;
    let mut obj = Object { base, size, prot, seg: SegKind::Data, is16: false, code: true, limit: None, shared: None, pristine: None };
    if dll {
        obj.pristine = Some(Arc::new(img));
    } else {
        let sp = space.as_deref_mut().unwrap();
        sp.alloc(size, prot | pag::COMMIT, SegKind::Data, Some(base)).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
        if !streamed.is_empty() {
            real_section_table(path, &mut img);
        }
        if !sp.poke_bytes(base, &img) {
            return Err(err::NOT_ENOUGH_MEMORY);
        }
        if !streamed.is_empty() {
            drop(img);
            place_above(path, sp, base, cut, &m, &data, &streamed)?;
        }
    }
    let _ = PAGE;

    let start = (!dll && h.entry != 0).then(|| Start {
        entry: Target::flat32(base.wrapping_add(h.entry), true),
        ..Default::default()
    });
    // A console program runs in a text window, a GUI program is a PM
    // program (FAPPTYP_WINDOWCOMPAT 2, WINDOWAPI 3).
    let app_type = if h.subsystem == pe::subsystem::WINDOWS_GUI { 3 } else { 2 };
    Ok(Arc::new(Module {
        hmte: super::alloc_hmte(),
        name: own,
        path: path.to_string(),
        specific,
        format: Format::Pe,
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

/// The sections of a large PE file whose data the file system left in the
/// file: (RVA, file offset, raw size), from the file's own section table.
pub(super) fn streamed_sections(path: &str, m: &pe::Module) -> Vec<(u32, u32, u32)> {
    if !m.sections.iter().any(|s| s.raw_size == 0 && s.virtual_size > crate::fs::HUGE_SECTION) {
        return Vec::new();
    }
    let mut h = alloc::vec![0u8; 64 << 10];
    let Ok(n) = crate::fs::read_at(path, 0, &mut h) else { return Vec::new() };
    h.truncate(n);
    let u16_at = |o: usize| h.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).unwrap_or(0);
    let u32_at = |o: usize| h.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
    let pe = u32_at(0x3c) as usize;
    let table = pe + 24 + u16_at(pe + 20);
    let mut out = Vec::new();
    for (i, s) in m.sections.iter().enumerate() {
        let e = table + 40 * i;
        let (raw, at) = (u32_at(e + 16), u32_at(e + 20));
        if s.raw_size == 0 && raw > crate::fs::HUGE_SECTION && at != 0 {
            out.push((s.rva, at, raw.min(s.virtual_size.max(raw))));
        }
    }
    out
}

/// The section table in the image as it is in the file: load_module_file
/// changed where the data is. (GraalVM's programs look there to map their
/// heap from the file.)
fn real_section_table(path: &str, img: &mut [u8]) {
    let mut h = alloc::vec![0u8; (64 << 10).min(img.len())];
    let Ok(n) = crate::fs::read_at(path, 0, &mut h) else { return };
    h.truncate(n);
    let u16_at = |o: usize| h.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let pe = h.get(0x3c..0x40).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) as usize;
    let table = pe + 24 + u16_at(pe + 20);
    for i in 0..u16_at(pe + 6) {
        // SizeOfRawData, PointerToRawData.
        let f = table + 40 * i + 16;
        if let (Some(to), Some(from)) = (img.get_mut(f..f + 8), h.get(f..f + 8)) {
            to.copy_from_slice(from);
        }
    }
}

/// Those sections into the whole image.
pub(super) fn fill_streamed(path: &str, streamed: &[(u32, u32, u32)], img: &mut [u8]) -> Result<(), u32> {
    if !streamed.is_empty() {
        real_section_table(path, img);
    }
    for &(rva, at, raw) in streamed {
        let end = (rva as usize + raw as usize).min(img.len());
        let mut b = img.get_mut(rva as usize..end).unwrap_or(&mut []);
        let mut at = at as u64;
        while !b.is_empty() {
            let n = b.len().min(1 << 20);
            match crate::fs::read_at(path, at, &mut b[..n]) {
                Ok(0) => break,
                Ok(n) => {
                    b = &mut b[n..];
                    at += n as u64;
                }
                Err(_) => return Err(err::BAD_EXE_FORMAT),
            }
        }
    }
    Ok(())
}

/// A program's sections at or above RVA `cut`: those whose data the
/// compacted file holds from it, those left in the file from the file in
/// pieces (so the kernel never holds them whole).
fn place_above(
    path: &str,
    sp: &mut AddressSpace,
    base: u32,
    cut: u32,
    m: &pe::Module,
    data: &[u8],
    streamed: &[(u32, u32, u32)],
) -> Result<(), u32> {
    for s in m.sections.iter().filter(|s| s.rva >= cut && s.raw_size != 0) {
        let n = s.raw_size.min(s.virtual_size.max(s.raw_size)) as usize;
        let Some(b) = data.get(s.raw_offset as usize..s.raw_offset as usize + n) else { continue };
        if !sp.poke_bytes(base + s.rva, b) {
            return Err(err::NOT_ENOUGH_MEMORY);
        }
    }
    let mut buf = alloc::vec![0u8; 1 << 20];
    for &(rva, at, raw) in streamed {
        let mut done = 0u32;
        while done < raw {
            let want = ((raw - done) as usize).min(buf.len());
            let n = crate::fs::read_at(path, (at + done) as u64, &mut buf[..want]).map_err(|_| err::BAD_EXE_FORMAT)?;
            if n == 0 {
                break;
            }
            if !sp.poke_bytes(base + rva + done, &buf[..n]) {
                return Err(err::NOT_ENOUGH_MEMORY);
            }
            done += n as u32;
        }
        crate::trace!("loader: {path}: read {done:#x} bytes of a section at {rva:#x} from the file");
    }
    Ok(())
}

/// W32STUB's stub for function `name` of system DLL `dll`, loading
/// W32STUB if it is not among the imports yet.
/// OLEAUT32's functions by ordinal (those programs import by number).
pub(super) fn oleaut32_name(dll: &str, o: u32) -> Option<&'static str> {
    let base = dll.rsplit(['\\', '/']).next().unwrap_or(dll);
    let base = base.split('.').next().unwrap_or(base);
    if !base.eq_ignore_ascii_case("OLEAUT32") {
        return None;
    }
    const LOW: [&str; 39] = [
        "SysAllocString", "SysReAllocString", "SysAllocStringLen", "SysReAllocStringLen", "SysFreeString", "SysStringLen",
        "VariantInit", "VariantClear", "VariantCopy", "VariantCopyInd", "VariantChangeType", "VariantTimeToDosDateTime",
        "DosDateTimeToVariantTime", "SafeArrayCreate", "SafeArrayDestroy", "SafeArrayGetDim", "SafeArrayGetElemsize",
        "SafeArrayGetUBound", "SafeArrayGetLBound", "SafeArrayLock", "SafeArrayUnlock", "SafeArrayAccessData",
        "SafeArrayUnaccessData", "SafeArrayGetElement", "SafeArrayPutElement", "SafeArrayCopy", "DispGetParam",
        "DispGetIDsOfNames", "DispInvoke", "CreateDispTypeInfo", "CreateStdDispatch", "RegisterActiveObject",
        "RevokeActiveObject", "GetActiveObject", "SafeArrayAllocDescriptor", "SafeArrayAllocData",
        "SafeArrayDestroyDescriptor", "SafeArrayDestroyData", "SafeArrayRedim",
    ];
    Some(match o {
        2..=40 => LOW[o as usize - 2],
        147 => "VariantChangeTypeEx",
        148 => "SafeArrayPtrOfIndex",
        149 => "SysStringByteLen",
        150 => "SysAllocStringByteLen",
        160 => "CreateTypeLib",
        161 => "LoadTypeLib",
        162 => "LoadRegTypeLib",
        163 => "RegisterTypeLib",
        164 => "QueryPathOfRegTypeLib",
        165 => "LHashValOfNameSys",
        166 => "LHashValOfNameSysA",
        183 => "LoadTypeLibEx",
        186 => "UnRegisterTypeLib",
        200 => "GetErrorInfo",
        201 => "SetErrorInfo",
        202 => "CreateErrorInfo",
        411 => "SafeArrayCreateVector",
        417 => "OleCreatePropertyFrame",
        418 => "OleLoadPicture",
        419 => "OleCreatePictureIndirect",
        420 => "OleCreateFontIndirect",
        421 => "OleTranslateColor",
        422 => "OleLoadPictureFile",
        423 => "OleSavePictureFile",
        424 => "OleLoadPicturePath",
        _ => return None,
    })
}

pub(super) fn stub(imports: &mut Imports, dll: &str, name: &str, load: Load) -> Result<Target, u32> {
    let i = match imports.index(super::STUB_DLL) {
        Some(i) => i,
        None => {
            imports.push(load(super::STUB_DLL)?);
            imports.index(super::STUB_DLL).ok_or(err::PROC_NOT_FOUND)?
        }
    };
    let dll = super::api_set_host(super::module_name(dll));
    match imports.target(i, ImportBy::Name(&alloc::format!("{dll}.{name}"))) {
        // COMBASE has most of OLE32's functions too.
        Err(_) if dll == "COMBASE" => imports.target(i, ImportBy::Name(&alloc::format!("OLE32.{name}"))),
        t => t,
    }
}

/// How W32STUB or W32CRT is loaded: the 32- or the 64-bit one.
pub(super) type Load = fn(&str) -> Result<Arc<Module>, u32>;

/// `name` in W32CRT, loaded as one more import if it is not one.
pub(super) fn crt(imports: &mut Imports, name: &str, load: Load) -> Result<Target, u32> {
    let i = match imports.index("W32CRT") {
        Some(i) => i,
        None => {
            imports.push(load("W32CRT")?);
            imports.index("W32CRT").ok_or(err::PROC_NOT_FOUND)?
        }
    };
    imports.target(i, ImportBy::Name(name))
}

/// A forwarder, "DLL.Name" or "DLL.#12", to a module of Win32's names.
pub(super) fn forwarder(f: &[u8]) -> Export {
    let f = s(f);
    let Some((dll, what)) = f.rsplit_once('.') else { return Export::None };
    let module = super::win32_import(dll);
    match what.strip_prefix('#').map(|n| n.parse::<u32>()) {
        Some(Ok(ordinal)) => Export::ForwardOrdinal { module, ordinal },
        _ => Export::ForwardName { module, name: what.to_string() },
    }
}

/// The stack sizes (reserve, commit) a PE program asks for.
pub fn stack_sizes(data: &[u8]) -> Option<(u32, u32)> {
    let Ok(os2_exe::Format::Pe { header }) = os2_exe::detect(data) else { return None };
    let m = pe::Module::parse(data, header).ok()?;
    let size = |v: u64| v.min(u32::MAX as u64) as u32;
    Some((size(m.header.stack_reserve), size(m.header.stack_commit)))
}
