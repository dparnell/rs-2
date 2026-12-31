//! Loading 16-bit segmented executables (NE).

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use os2_exe::ne::{self, flags, sflags, target, Entry, SourceKind};

use super::{err, Export, Format, ImportBy, Imports, Module, Object, Pending, Start, Target};
use super::lxload::{ImportKey, KeptExe};
use crate::vm::{self, pag, AddressSpace, SegKind, SharedMem, PAGE};

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

pub fn load(
    path: &str,
    data: Arc<[u8]>,
    header: usize,
    dll: bool,
    specific: bool,
    mut space: Option<&mut AddressSpace>,
) -> Result<Arc<Module>, u32> {
    let m = ne::Module::parse(&data, header).map_err(|_| err::BAD_EXE_FORMAT)?;
    let h = &m.header;
    if h.flags & flags::NOT_LOADABLE != 0 {
        return Err(err::EXE_MARKED_INVALID);
    }
    if (h.flags & flags::LIBRARY != 0) != dll {
        return Err(err::INVALID_MODULETYPE);
    }
    // Windows modules (docs/WIN16.md) import KERNEL, USER, GDI... from
    // rs2's Win16 layer. Self-loading programs bring their own segment
    // loader, which needs Windows' loader interface: not supported.
    let windows = h.target_os == target::WINDOWS;
    if windows && h.flags & flags::SELF_LOADING != 0 {
        crate::trace!("loader: {path}: self-loading Windows programs are not supported");
        return Err(err::BAD_EXE_FORMAT);
    }
    let segs = m.segments().map_err(|_| err::BAD_EXE_FORMAT)?;
    let import_names: Vec<String> =
        m.import_modules().map_err(|_| err::BAD_EXE_FORMAT)?.iter().map(|n| s(n)).collect();
    let (load_names, ord_bases): (Vec<String>, Vec<u32>) = if windows {
        // Windows finds a program's DLLs in the program's directory, then
        // the Windows directories (C:\WINDOWS, docs/WIN16.md), then the
        // PATH (here LIBPATH).
        let dir = &path[..path.rfind('\\').map_or(0, |i| i + 1)];
        import_names
            .iter()
            .map(|n| match super::win16_import(n) {
                (m, 0) if super::find_loaded(&m).is_none() => {
                    let found = [dir, "C:\\WINDOWS\\SYSTEM\\", "C:\\WINDOWS\\"]
                        .iter()
                        .filter(|d| !d.is_empty())
                        .map(|d| alloc::format!("{d}{m}.DLL"))
                        .find(|f| crate::fs::exists(f));
                    (found.unwrap_or(m), 0)
                }
                r => r,
            })
            .unzip()
    } else {
        (import_names.clone(), alloc::vec![0; import_names.len()])
    };
    // A Windows program's process has the BIOS data area (its DLLs'
    // __0040H imports point there too).
    if windows && !dll {
        if let Some(sp) = space.as_deref_mut() {
            crate::infoseg::attach_bios(sp);
        }
    }
    let autodata = (h.autodata != 0).then(|| h.autodata as usize - 1);

    // Segment sizes: the automatic data segment also holds the local heap
    // and (for programs whose SS is DGROUP) the stack.
    let mut sizes = Vec::with_capacity(segs.len());
    // A Windows program's is 64 KB: its stack follows the static data,
    // and the local heap gets the rest (it grows in place, as LocalAlloc
    // grows DGROUP on Windows).
    for (i, sg) in segs.iter().enumerate() {
        let mut size = sg.min_alloc.max(sg.file_size);
        if Some(i) == autodata {
            size += h.heap as u32;
            if !dll && h.ss as usize == i + 1 {
                size += h.stack as u32;
            }
            size = if windows { 0x10000 } else { size.min(0x10000) };
        }
        sizes.push(size.max(1));
    }

    // Addresses: one 64 KB tile per segment. A resource larger than
    // 64 KB is in consecutive segments (resources with the same type and
    // name): a huge segment, in consecutive tiles of a program.
    let runs = if windows { alloc::vec![1; segs.len()] } else { huge_runs(&data, header, &m, segs.len()) };
    let mut bases = Vec::with_capacity(segs.len());
    let mut next: Option<u32> = None;
    for (i, &size) in sizes.iter().enumerate() {
        let base = if dll {
            if windows { vm::reserve_win16(size) } else { vm::reserve_shared(size, None) }.ok_or(err::NOT_ENOUGH_MEMORY)?
        } else {
            let sp = space.as_deref_mut().unwrap();
            // Reserve as we go so later segments get distinct tiles.
            let b = match next.take() {
                Some(b) => b,
                None => sp.find_private(size.max(runs[i] as u32 * 0x10000)).ok_or(err::NOT_ENOUGH_MEMORY)?,
            };
            if runs[i] > 1 {
                next = Some(b + 0x10000);
            }
            sp.alloc(size, pag::READ | pag::WRITE | pag::COMMIT, SegKind::Data, Some(b))
                .map_err(|_| err::NOT_ENOUGH_MEMORY)?;
            b
        };
        bases.push(base);
    }
    let sel_of = |seg: usize| vm::tile_selector(bases[seg]);

    // Exports.
    let seg_target = |seg: u8, off: u16| -> Option<Target> {
        let i = (seg as usize).checked_sub(1)?;
        (i < segs.len()).then(|| Target::far16(sel_of(i), off, bases[i] + off as u32))
    };
    let mut exports = Vec::new();
    for e in m.entries().map_err(|_| err::BAD_EXE_FORMAT)? {
        exports.push(match e {
            Entry::Unused => Export::None,
            Entry::Fixed { segment, offset, .. } | Entry::Movable { segment, offset, .. } => {
                seg_target(segment, offset).map_or(Export::None, Export::At)
            }
            Entry::Constant { value, .. } => Export::At(Target::constant(value)),
        });
    }
    let mut names = BTreeMap::new();
    for (n, ord) in m.exported_names().map_err(|_| err::BAD_EXE_FORMAT)? {
        names.insert(s(n), ord);
    }

    // The imported modules; DLLs may import each other (loader::Pending).
    let own = m.name().map(s).unwrap_or_else(|_| super::module_name(path)).to_ascii_uppercase();
    // A DLL loaded by its path is not what imports of its name mean, but
    // what imports of that path mean (loader::PENDING).
    let _pending = dll.then(|| Pending::add(&own, path, specific, &exports, &names));
    let imports = Imports::load(&own, &load_names)?;

    // An OS/2 program's code segments, shared by its instances: kept from
    // an earlier load if nothing they were made from has changed, else
    // made now (lxload::KeptExe). A Windows program's code is written to.
    let shareable = |i: usize| !dll && !windows && segs[i].flags & sflags::DATA == 0;
    let spans: Vec<(u32, u32)> = bases.iter().zip(&sizes).map(|(&b, &z)| (b, z)).collect();
    let mut kept = if dll || windows { None } else { KeptExe::take(path, &data, &spans, &imports) };
    // The imports the relocations of the code made now use.
    let mut used = BTreeMap::<(u16, ImportKey), Target>::new();

    // Segment images.
    let mut images: Vec<Vec<u8>> = Vec::with_capacity(segs.len());
    for (i, sg) in segs.iter().enumerate() {
        if kept.as_ref().is_some_and(|k| k.object(i).is_some()) {
            images.push(Vec::new());
            continue;
        }
        let mut img = super::zeroed((sizes[i] as usize).next_multiple_of(PAGE as usize))?;
        if sg.file_size > 0 {
            let raw = m.segment_data(sg).map_err(|_| err::BAD_EXE_FORMAT)?;
            if sg.flags & sflags::ITERATED != 0 {
                os2_exe::lx::expand_iterated(raw, &mut img).map_err(|_| err::BAD_EXE_FORMAT)?;
            } else {
                let n = raw.len().min(img.len());
                img[..n].copy_from_slice(&raw[..n]);
            }
        }
        images.push(img);
    }

    // A Windows module's exported procedures load DS from AX (`push ds;
    // pop ax; nop` or `mov ax, ds; nop`, then `mov ds, ax`): Windows'
    // loader makes a DLL's first instruction `mov ax, DGROUP`, so that
    // they get the DLL's data whoever calls them. A program's get AX from
    // the thunk MakeProcInstance made with the instance's DS; here each
    // program is a process of its own (one instance, its segments
    // private), so its exports get the same `mov ax, DGROUP` and
    // MakeProcInstance gives back the procedure itself. Called from a DLL
    // (Open Watcom's FMEDIT calling the Dialog Editor's object routines)
    // they had the DLL's DS.
    if windows {
        if let Some(a) = autodata {
            let [lo, hi] = sel_of(a).to_le_bytes();
            for e in m.entries().map_err(|_| err::BAD_EXE_FORMAT)? {
                let (Entry::Fixed { segment, offset, flags: fl } | Entry::Movable { segment, offset, flags: fl }) = e else { continue };
                let i = segment as usize;
                if fl & 1 == 0 || i == 0 || i > segs.len() || segs[i - 1].flags & sflags::DATA != 0 {
                    continue;
                }
                let img = &mut images[i - 1];
                let o = offset as usize;
                if o + 3 <= img.len() && matches!(img[o..o + 3], [0x1e, 0x58, 0x90] | [0x8c, 0xd8, 0x90]) {
                    img[o..o + 3].copy_from_slice(&[0xb8, lo, hi]);
                }
            }
        }
    }


    // Relocations.
    for (i, sg) in segs.iter().enumerate() {
        if images[i].is_empty() {
            continue;
        }
        let record = shareable(i);
        for r in m.relocs(sg).map_err(|_| err::BAD_EXE_FORMAT)? {
            let t = match r.target {
                ne::Target::Internal { segment, offset } => {
                    seg_target(segment, offset).ok_or(err::INVALID_SEGMENT_NUMBER)?
                }
                ne::Target::InternalEntry { ordinal } => match exports.get(ordinal as usize - 1) {
                    Some(Export::At(t)) => *t,
                    _ => return Err(err::INVALID_ORDINAL),
                },
                ne::Target::ImportOrdinal { module, ordinal } => {
                    let base = ord_bases.get(module as usize - 1).copied().unwrap_or(0);
                    let constant = (base != 0)
                        .then(|| super::WIN16_CONSTANTS.iter().find(|c| c.0 == base + ordinal as u32))
                        .flatten();
                    if let Some(&(_, v)) = constant {
                        Target::constant(v)
                    } else if let Some(sel) = (base == 1000).then(|| crate::infoseg::real_mode_selector(ordinal)).flatten() {
                        // __0040H and the other real-mode segments: the
                        // first megabyte's image (infoseg.rs).
                        if let Some(sp) = space.as_deref_mut() {
                            crate::infoseg::attach_bios(sp);
                        }
                        Target::constant(sel)
                    } else {
                        let found = imports.target(module, ImportBy::Ordinal(base + ordinal as u32));
                        let mname = import_names.get(module as usize - 1).map(|s| s.as_str()).unwrap_or("?");
                        match found {
                            Ok(t) => {
                                if record {
                                    used.insert((module, ImportKey::Ordinal(base + ordinal as u32)), t);
                                }
                                t
                            }
                            // A Windows module's import WIN16 does not have:
                            // as on Windows, the program loads and a call
                            // to it ends the program ("Call to Undefined
                            // Dynalink").
                            Err(_) if base != 0 => {
                                crate::trace!("loader: {path}: import {mname}.{ordinal} not found: undefined dynalink");
                                imports.target(module, ImportBy::Ordinal(super::WIN16_UNDEFINED))?
                            }
                            Err(e) => {
                                crate::trace!("loader: {path}: import {mname}.{ordinal} not found");
                                super::set_fail(mname);
                                return Err(e);
                            }
                        }
                    }
                }
                ne::Target::ImportName { module, name_offset } => {
                    let name = m.imported_name(name_offset).map(s).map_err(|_| err::BAD_EXE_FORMAT)?;
                    match imports.target(module, ImportBy::Name(&name)) {
                        Ok(t) => {
                            if record {
                                used.insert((module, ImportKey::Name(name.clone())), t);
                            }
                            t
                        }
                        Err(_) if ord_bases.get(module as usize - 1).is_some_and(|&b| b != 0) => {
                            crate::trace!("loader: {path}: import {name} not found: undefined dynalink");
                            imports.target(module, ImportBy::Ordinal(super::WIN16_UNDEFINED))?
                        }
                        Err(e) => {
                            crate::trace!("loader: {}: import {} not found", path, name);
                            super::set_fail(import_names.get(module as usize - 1).map(|s| s.as_str()).unwrap_or("?"));
                            return Err(e);
                        }
                    }
                }
                ne::Target::OsFixup { .. } => continue,
            };
            let img = &mut images[i];
            if r.additive {
                apply(img, r.offset as usize, r.kind, &t, true)?;
            } else {
                // The source locations form a chain through the segment.
                let mut off = r.offset as usize;
                let mut guard = 0;
                loop {
                    if off + 2 > img.len() || guard > 0x8000 {
                        return Err(err::RELOC_CHAIN_XEEDS_SEGLIM);
                    }
                    let next = u16::from_le_bytes([img[off], img[off + 1]]);
                    apply(img, off, r.kind, &t, false)?;
                    // Byte fixups do not chain.
                    if next == 0xffff || r.kind == SourceKind::LoByte {
                        break;
                    }
                    off = next as usize;
                    guard += 1;
                }
            }
        }
    }

    // Place segments.
    let mut objects = Vec::with_capacity(segs.len());
    let mut made: Vec<(usize, Arc<SharedMem>)> = Vec::new();
    for (i, sg) in segs.iter().enumerate() {
        let data_seg = sg.flags & sflags::DATA != 0;
        let mut prot = pag::READ;
        if data_seg {
            if sg.flags & sflags::READONLY == 0 {
                prot |= pag::WRITE;
            }
        } else {
            prot |= pag::EXECUTE;
            // Windows programs write to code through data aliases
            // (AllocCStoDSAlias): its pages are writable, its descriptor
            // stays execute/read.
            if windows {
                prot |= pag::WRITE;
            }
        }
        let seg = if data_seg { SegKind::Data } else { SegKind::Code16 };
        let base = bases[i];
        let size = sizes[i].next_multiple_of(PAGE);
        let limit = Some(sizes[i] - 1);
        let img = core::mem::take(&mut images[i]);
        let mut obj =
            Object { base, size, prot, seg, is16: true, code: !data_seg, limit, shared: None, pristine: None };
        if dll {
            // A Windows DLL is the process's own, code and data: each
            // Windows task is a process, the DLL is initialised in each,
            // and its code may be written.
            let shared = !windows && (!data_seg || sg.flags & sflags::SHARED != 0 || prot & pag::WRITE == 0);
            if shared {
                let sm = SharedMem::filled(base, size, prot, img).ok_or(err::NOT_ENOUGH_MEMORY)?;
                obj.shared = Some(sm);
            } else {
                obj.pristine = Some(Arc::new(img));
            }
        } else if shareable(i) {
            let sm = match kept.as_ref().and_then(|k| k.object(i)) {
                Some(sm) => sm,
                None => {
                    let mut sm = SharedMem::filled(base, size, prot, img).ok_or(err::NOT_ENOUGH_MEMORY)?;
                    // At an address of each process's own, not in the
                    // shared arena.
                    Arc::get_mut(&mut sm).unwrap().arena = false;
                    made.push((i, sm.clone()));
                    sm
                }
            };
            let sp = space.as_deref_mut().unwrap();
            sp.free(base).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
            sp.map_shared(sm, prot, seg);
            sp.set_seg_limit(base, sizes[i] - 1);
        } else {
            let sp = space.as_deref_mut().unwrap();
            // Replace the placeholder reservation with the real protection.
            sp.free(base).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
            sp.alloc(size, prot | pag::COMMIT, seg, Some(base)).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
            sp.set_seg_limit(base, sizes[i] - 1);
            // Pages of zeros (the heap and stack of DGROUP) come in on
            // first use.
            super::lxload::poke_nonzero(sp, base, &img)?;
        }
        objects.push(obj);
    }
    if !made.is_empty() {
        kept = Some(KeptExe::new(path, &data, &spans, used, made));
    }
    if let Some(k) = kept {
        k.put();
    }

    let start = seg_target(h.cs as u8, h.ip).map(|entry| {
        let ss = h.ss as usize;
        let sp = if h.sp == 0 && ss >= 1 && ss <= sizes.len() {
            if windows {
                // Windows: the stack ends after the data and the stack size.
                let sg = &segs[ss - 1];
                ((sg.min_alloc.max(sg.file_size) + h.stack as u32).min(0xfffe) & !1) as u16
            } else {
                sizes[ss - 1] as u16
            }
        } else {
            h.sp
        };
        let stack = if ss >= 1 && ss <= segs.len() {
            Target::far16(sel_of(ss - 1), sp, bases[ss - 1] + sp as u32)
        } else {
            Target::default()
        };
        Start {
            entry,
            stack,
            autodata,
            autodata_size: autodata.map(|a| sizes[a] & 0xffff).unwrap_or(0),
            windows: windows.then_some((h.heap, h.stack)),
        }
    });
    let name = m.name().map(s).unwrap_or_else(|_| super::module_name(path));
    Ok(Arc::new(Module {
        hmte: super::alloc_hmte(),
        name: name.to_ascii_uppercase(),
        path: path.to_string(),
        format: Format::Ne,
        is_dll: dll,
        is16: true,
        app_type: super::app_type_from_flags((h.flags as u32 & 0x0700) >> 8),
        objects,
        exports,
        names,
        imports: imports.modules(),
        cyclic: crate::sync::SpinLock::new(Vec::new()),
        start: if dll { None } else { start },
        init: if dll { start } else { None },
        per_process_init: windows || h.flags & flags::PER_PROCESS_INIT != 0,
        per_process_term: false,
        specific,
        global_init_done: core::sync::atomic::AtomicBool::new(false),
        tls: Default::default(),
        image: Some(data.clone()),
        file_sum: None,
    }))
}

fn apply(img: &mut [u8], at: usize, kind: SourceKind, t: &Target, additive: bool) -> Result<(), u32> {
    let rd16 = |img: &[u8], o: usize| u16::from_le_bytes([img[o], img[o + 1]]);
    let need = match kind {
        SourceKind::LoByte => 1,
        SourceKind::Selector | SourceKind::Offset16 => 2,
        SourceKind::Pointer1616 | SourceKind::Offset32 => 4,
        SourceKind::Pointer1632 => 6,
    };
    if at + need > img.len() {
        return Err(err::RELOC_CHAIN_XEEDS_SEGLIM);
    }
    let base_off = if additive && need >= 2 { rd16(img, at) } else { 0 };
    let off = t.off.wrapping_add(base_off);
    match kind {
        SourceKind::LoByte => img[at] = img[at].wrapping_add(t.off as u8),
        SourceKind::Selector => img[at..at + 2].copy_from_slice(&t.sel.to_le_bytes()),
        SourceKind::Offset16 => img[at..at + 2].copy_from_slice(&off.to_le_bytes()),
        SourceKind::Pointer1616 => {
            img[at..at + 2].copy_from_slice(&off.to_le_bytes());
            img[at + 2..at + 4].copy_from_slice(&t.sel.to_le_bytes());
        }
        SourceKind::Offset32 => {
            let v = if t.is16 { off as u32 } else { t.flat.wrapping_add(base_off as u32) };
            img[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        SourceKind::Pointer1632 => {
            let (o, sel) = if t.is16 { (off as u32, t.sel) } else { (t.flat, t.flat_sel) };
            img[at..at + 4].copy_from_slice(&o.to_le_bytes());
            img[at + 4..at + 6].copy_from_slice(&sel.to_le_bytes());
        }
    }
    Ok(())
}

/// For each segment of an OS/2 NE module, how many segments (itself
/// included) the huge resource it is part of has from it on: resources
/// are the last segments, and a resource larger than 64 KB takes several
/// table entries of the same type and name in a row.
fn huge_runs(data: &[u8], header: usize, m: &ne::Module, nsegs: usize) -> Vec<usize> {
    let mut runs = alloc::vec![1; nsegs];
    let n = m.header.resource_count as usize;
    let table = header + m.header.resource_table as usize;
    let Some(first) = nsegs.checked_sub(n) else { return runs };
    let entry = |i: usize| data.get(table + 4 * i..table + 4 * i + 4).map(|b| [b[0], b[1], b[2], b[3]]);
    for i in (0..n.saturating_sub(1)).rev() {
        if entry(i).is_some() && entry(i) == entry(i + 1) {
            runs[first + i] = runs[first + i + 1] + 1;
        }
    }
    runs
}

