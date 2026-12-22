//! Loading 32-bit linear executables (LX).

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use os2_exe::lx::{self, mflags, oflags, Entry, SourceKind};

use super::{err, patch, Export, Format, ImportBy, Imports, Module, Object, Pending, Start, Target};
use crate::vm::{self, pag, AddressSpace, SegKind, SharedMem, PAGE, TILE};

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
    let m = lx::Module::parse(&data, header).map_err(|_| err::BAD_EXE_FORMAT)?;
    let h = &m.header;
    if h.module_flags & mflags::NOT_LOADABLE != 0 {
        return Err(err::EXE_MARKED_INVALID);
    }
    if h.is_library() != dll {
        return Err(err::INVALID_MODULETYPE);
    }
    let lxobjs = m.objects().map_err(|_| err::BAD_EXE_FORMAT)?;
    let import_names: Vec<String> =
        m.import_modules().map_err(|_| err::BAD_EXE_FORMAT)?.iter().map(|n| s(n)).collect();

    // Choose an address for each object.
    // Flag 0x10 says the internal fixups were applied for the preferred
    // bases; a module that still carries their records can go elsewhere
    // (Open Watcom's DLLs: bases 0x10000.. and every record kept;
    // VisualAge Smalltalk's EMNTV50.DLL).
    let fixups_stripped = h.module_flags & mflags::INTERNAL_FIXUPS_REMOVED != 0
        && !lxobjs.iter().any(|o| {
            (0..o.page_count).any(|i| {
                m.fixups(o.page_index + i).is_ok_and(|f| f.iter().any(|f| matches!(f.target, lx::Target::Internal { .. } | lx::Target::InternalEntry { .. })))
            })
        });
    let no_fixups = fixups_stripped
        && lxobjs.iter().all(|o| (0..o.page_count).all(|i| m.fixups(o.page_index + i).is_ok_and(|f| f.is_empty())));
    let mut bases = Vec::with_capacity(lxobjs.len());
    let mut placed_high = Vec::with_capacity(lxobjs.len());
    for o in &lxobjs {
        let size = o.virtual_size.max(1);
        // Objects marked for high memory (OBJHIGHMEM) go to the high shared
        // arena if the module can be relocated; never 16-bit objects or
        // ones that need 16:16 aliases (IBM's later kernels do the same).
        let high = dll
            && o.flags & oflags::HIGHMEM != 0
            && o.flags & (oflags::ALIAS_16_16 | oflags::RESOURCE) == 0
            && o.flags & oflags::BIG != 0
            && (!fixups_stripped || no_fixups);
        let base = if let Some(b) = high.then(|| vm::reserve_shared_high(size)).flatten() {
            b
        } else if dll {
            match vm::reserve_shared(size, Some(o.base)) {
                Some(b) => b,
                // Resource objects are never fixed up: they may go
                // anywhere (resource-only DLLs have base 0 and no fixups),
                // and so may DLLs without a single fixup record (data
                // DLLs such as ICU's ICUDT.DLL, linked at 0x10000 with
                // the "internal fixups removed" flag: nothing in them
                // depends on their address).
                None if !fixups_stripped || o.flags & oflags::RESOURCE != 0 || no_fixups => {
                    vm::reserve_shared(size, None).ok_or(err::NOT_ENOUGH_MEMORY)?
                }
                None => return Err(err::NOT_ENOUGH_MEMORY),
            }
        } else {
            let sp = space.as_deref_mut().unwrap();
            let span = size.next_multiple_of(TILE);
            let fits = |b: u32| {
                sp.is_free(b, size)
                    && bases.iter().all(|&(ob, os): &(u32, u32)| b + span <= ob || b >= ob + os.next_multiple_of(TILE))
            };
            if o.base % TILE == 0 && fits(o.base) {
                o.base
            } else if fixups_stripped && o.flags & oflags::RESOURCE == 0 {
                // Resource objects are never fixed up, so they may go
                // anywhere (linkers give them base 0).
                return Err(err::NOT_ENOUGH_MEMORY);
            } else {
                let mut b = vm::ARENA_START;
                while !fits(b) {
                    b += TILE;
                    if b >= vm::TILED_TOP {
                        return Err(err::NOT_ENOUGH_MEMORY);
                    }
                }
                b
            }
        };
        bases.push((base, size));
        placed_high.push(high && base >= vm::HIGH_BASE);
    }
    // A DLL whose objects could not all have their own bases moves as one
    // block: every object by the same amount, so that they keep their
    // distances. rs2's own DLLs (elf2lx) reach their data from their code
    // GOT-relative, which no fixup corrects; Qt's hundred DLLs fill the
    // shared arena before kLIBC loads UCONV.DLL, whose code and data then
    // went to unrelated places.
    if dll {
        let group: Vec<usize> =
            (0..lxobjs.len()).filter(|&i| !placed_high[i] && lxobjs[i].flags & oflags::RESOURCE == 0).collect();
        if group.len() > 1 && group.iter().any(|&i| bases[i].0 != lxobjs[i].base) {
            let objs: Vec<(u32, u32)> = group.iter().map(|&i| (lxobjs[i].base, bases[i].1)).collect();
            for &i in &group {
                vm::release_shared(bases[i].0);
            }
            if let Some(d) = vm::reserve_shared_group(&objs) {
                for &i in &group {
                    bases[i].0 = lxobjs[i].base.wrapping_add(d);
                }
            } else {
                for &i in &group {
                    let (b, size) = bases[i];
                    bases[i].0 = vm::reserve_shared(size, Some(b))
                        .or_else(|| vm::reserve_shared(size, None))
                        .ok_or(err::NOT_ENOUGH_MEMORY)?;
                }
            }
        }
    }
    if crate::api::tracing() {
        crate::trace!("    {path}: objects at {:x?}", bases);
    }

    let is16 = |o: &lx::Object| o.flags & oflags::BIG == 0;
    let target_in = |obj: usize, off: u32| -> Target {
        let o = &lxobjs[obj];
        let base = bases[obj].0;
        if is16(o) {
            Target::far16(vm::tile_selector(base), off as u16, base.wrapping_add(off))
        } else {
            Target::flat32(base.wrapping_add(off), o.flags & oflags::EXEC != 0)
        }
    };

    // Exports.
    let entries = m.entries().map_err(|_| err::BAD_EXE_FORMAT)?;
    let mut exports = Vec::with_capacity(entries.len());
    for e in &entries {
        exports.push(match *e {
            Entry::Unused => Export::None,
            // An entry in no object (a bundle with object 0, as GCC
            // runtime DLLs export ___popcount_tab) is an absolute value.
            Entry::Entry16 { object, offset, .. } | Entry::CallGate { object, offset, .. }
                if object == 0 || object as usize > lxobjs.len() =>
            {
                Export::At(Target::absolute(offset as u32))
            }
            Entry::Entry32 { object, offset, .. } if object == 0 || object as usize > lxobjs.len() => {
                Export::At(Target::absolute(offset))
            }
            Entry::Entry16 { object, offset, .. } | Entry::CallGate { object, offset, .. } => {
                Export::At(target_in(object as usize - 1, offset as u32))
            }
            Entry::Entry32 { object, offset, .. } => Export::At(target_in(object as usize - 1, offset)),
            Entry::Forwarder { module, by_ordinal, value } => {
                let mname = import_names.get(module as usize - 1).cloned().unwrap_or_default();
                if by_ordinal {
                    Export::ForwardOrdinal { module: mname, ordinal: value }
                } else {
                    let name = m.import_proc_name(value).map(s).unwrap_or_default();
                    Export::ForwardName { module: mname, name }
                }
            }
        });
    }
    let mut names = BTreeMap::new();
    for (n, ord) in m.exported_names().map_err(|_| err::BAD_EXE_FORMAT)? {
        names.insert(s(n), ord);
    }

    // The imported modules, loaded now that this DLL's exports are known:
    // DLLs may import each other (loader::Pending).
    let own = m.name().map(s).unwrap_or_else(|_| super::module_name(path)).to_ascii_uppercase();
    // A DLL loaded by its path is not what imports of its name mean, but
    // what imports of that path mean (loader::PENDING).
    let _pending = dll.then(|| Pending::add(&own, path, specific, &exports, &names));
    let mut imports = Imports::load(&own, &import_names)?;
    // Forwarder targets are dependencies.
    for e in &exports {
        if let Export::ForwardOrdinal { module, .. } | Export::ForwardName { module, .. } = e {
            let mname = super::module_name(module);
            if !imports.has(&mname) && !Pending::has(&mname) {
                if let Ok(dep) = super::load_global(module) {
                    imports.push(dep);
                }
            }
        }
    }

    // An object's contents, fixed up.
    let ps = h.page_size as usize;
    let contents = |oi: usize, o: &lx::Object| -> Result<Vec<u8>, u32> {
        let len = (o.virtual_size as usize).max(o.page_count as usize * ps).next_multiple_of(PAGE as usize);
        let mut img = super::zeroed(len.max(PAGE as usize))?;
        for i in 0..o.page_count {
            let at = i as usize * ps;
            m.load_page(o.page_index + i, &mut img[at..at + ps]).map_err(|_| err::BAD_EXE_FORMAT)?;
        }
        for pi in 0..o.page_count {
            let page = o.page_index + pi;
            let fixups = m.fixups(page).map_err(|_| err::BAD_EXE_FORMAT)?;
            for f in fixups {
                let t = match f.target {
                    lx::Target::Internal { object, offset } => {
                        let oi2 = object as usize - 1;
                        if oi2 >= lxobjs.len() {
                            return Err(err::BAD_EXE_FORMAT);
                        }
                        target_in(oi2, offset.wrapping_add(f.additive))
                    }
                    lx::Target::InternalEntry { ordinal } => {
                        match exports.get(ordinal as usize - 1) {
                            Some(Export::At(t)) => add(*t, f.additive),
                            _ => return Err(err::INVALID_ORDINAL),
                        }
                    }
                    lx::Target::ImportOrdinal { module, ordinal } => {
                        let t = imports.target(module, ImportBy::Ordinal(ordinal)).map_err(|e| {
                            crate::trace!(
                                "loader: {}: import {}.{} not found",
                                path,
                                import_names.get(module as usize - 1).map(|s| s.as_str()).unwrap_or("?"),
                                ordinal
                            );
                            super::set_fail(import_names.get(module as usize - 1).map(|s| s.as_str()).unwrap_or("?"));
                            e
                        })?;
                        add(t, f.additive)
                    }
                    lx::Target::ImportName { module, name_offset } => {
                        let name = m.import_proc_name(name_offset).map(s).map_err(|_| err::BAD_EXE_FORMAT)?;
                        let t = imports.target(module, ImportBy::Name(&name)).map_err(|e| {
                            crate::trace!("loader: {}: import {} not found", path, name);
                            super::set_fail(import_names.get(module as usize - 1).map(|s| s.as_str()).unwrap_or("?"));
                            e
                        })?;
                        add(t, f.additive)
                    }
                };
                let page_off = pi as isize * ps as isize;
                if let (true, lx::Target::Internal { object, offset }) = (f.chained, f.target) {
                    let start = page_off as usize;
                    let page = &img[start.min(img.len())..(start + ps as usize).min(img.len())];
                    let first = f.sources.first().copied().unwrap_or(-1);
                    for (src, off) in lx::fixup_chain(page, first, offset) {
                        let t = target_in(object as usize - 1, off.wrapping_add(f.additive));
                        let at = page_off + src as isize;
                        let src_flat = bases[oi].0 as i64 + at as i64;
                        apply(&mut img, at, f.kind, &t, src_flat as u32, f.alias);
                    }
                    continue;
                }
                for &src in &f.sources {
                    let at = page_off + src as isize;
                    let src_flat = bases[oi].0 as i64 + at as i64;
                    apply(&mut img, at, f.kind, &t, src_flat as u32, f.alias);
                }
            }
        }
        Ok(img)
    };

    // Place the objects, one after the other: a large one is in memory
    // only once, and none while the imports load.
    let mut objects = Vec::with_capacity(lxobjs.len());
    for (i, o) in lxobjs.iter().enumerate() {
        let mut prot = 0;
        if o.flags & oflags::READ != 0 {
            prot |= pag::READ;
        }
        if o.flags & oflags::WRITE != 0 {
            prot |= pag::WRITE;
        }
        if o.flags & oflags::EXEC != 0 {
            prot |= pag::EXECUTE | pag::READ;
        }
        let code = o.flags & oflags::EXEC != 0;
        // The tiles of read-only code objects are 16-bit code selectors,
        // also for 32-bit objects that do not ask for 16:16 aliases:
        // thunks return through them, and kLIBC's 16-bit thunk (LIBCN0)
        // RETFs into the DosFlatToSel of an address in its 32-bit code.
        let seg = match (code, o.flags & oflags::WRITE == 0 || is16(o)) {
            (true, true) => SegKind::Code16,
            _ => SegKind::Data,
        };
        let (base, size) = bases[i];
        let size = size.next_multiple_of(PAGE);
        let limit = if is16(o) && o.virtual_size <= 0x10000 { Some(o.virtual_size.max(1) - 1) } else { None };
        let mut img = contents(i, o)?;
        img.truncate(size as usize);
        let mut obj = Object {
            base,
            size,
            prot,
            seg,
            is16: is16(o),
            code,
            limit,
            shared: None,
            pristine: None,
        };
        if dll {
            let shared = o.flags & oflags::SHARED != 0 || o.flags & oflags::WRITE == 0;
            if shared {
                // Writable shared data: its loaded contents, to start over
                // from when the module is loaded again after it was let go
                // everywhere (loader::load_global).
                if o.flags & oflags::WRITE != 0 {
                    let mut copy = super::zeroed(img.len())?;
                    copy.copy_from_slice(&img);
                    obj.pristine = Some(copy);
                }
                obj.shared = Some(SharedMem::filled(base, size, prot, img).ok_or(err::NOT_ENOUGH_MEMORY)?);
            } else {
                obj.pristine = Some(img);
            }
        } else {
            let sp = space.as_deref_mut().unwrap();
            sp.alloc(size, prot | pag::COMMIT, seg, Some(base)).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
            if let Some(l) = limit {
                sp.set_seg_limit(base, l);
            }
            // Pages that are all zeros (uninitialised data, the stack
            // object) are left to come in on first use: the object is
            // committed, so they are zero-filled then. Filling them now cost
            // a zeroed frame and a copy of zeros for every page of them.
            let pages = img.chunks(PAGE as usize).collect::<Vec<_>>();
            let mut i = 0;
            while i < pages.len() {
                if pages[i].iter().all(|&b| b == 0) {
                    i += 1;
                    continue;
                }
                let run = pages[i..].iter().take_while(|p| p.iter().any(|&b| b != 0)).count();
                let at = i * PAGE as usize;
                let end = (at + run * PAGE as usize).min(img.len());
                if !sp.poke_bytes(base + at as u32, &img[at..end]) {
                    return Err(err::NOT_ENOUGH_MEMORY);
                }
                i += run;
            }
        }
        objects.push(obj);
    }

    let target_of = |obj: u32, off: u32| -> Option<Target> {
        (obj != 0 && (obj as usize) <= lxobjs.len()).then(|| target_in(obj as usize - 1, off))
    };
    let autodata = (h.autodata_object != 0).then(|| h.autodata_object as usize - 1);
    let start_info = target_of(h.eip_object, h.eip).map(|entry| Start {
        entry,
        stack: target_of(h.esp_object, h.esp).unwrap_or_default(),
        autodata,
        autodata_size: autodata.map(|a| lxobjs[a].virtual_size).unwrap_or(0),
        windows: None,
    });
    let all16 = lxobjs.iter().all(|o| is16(o));
    let (image, file_sum) = super::keep(&data, !m.resources().is_ok_and(|r| r.is_empty()));
    Ok(Arc::new(Module {
        hmte: super::alloc_hmte(),
        name: own,
        path: path.to_string(),
        format: Format::Lx,
        is_dll: dll,
        is16: all16,
        app_type: super::app_type_from_flags((h.module_flags & mflags::APP_TYPE_MASK) >> 8),
        objects,
        exports,
        names,
        imports: imports.modules(),
        cyclic: crate::sync::SpinLock::new(Vec::new()),
        start: if dll { None } else { start_info },
        init: if dll { start_info } else { None },
        per_process_init: h.module_flags & mflags::PER_PROCESS_INIT != 0,
        per_process_term: h.module_flags & mflags::PER_PROCESS_TERM != 0,
        specific,
        global_init_done: core::sync::atomic::AtomicBool::new(false),
        tls: Default::default(),
        image,
        file_sum,
    }))
}

fn add(t: Target, additive: u32) -> Target {
    if additive == 0 {
        return t;
    }
    Target { flat: t.flat.wrapping_add(additive), off: t.off.wrapping_add(additive as u16), ..t }
}

fn apply(img: &mut [u8], at: isize, kind: SourceKind, t: &Target, src_flat: u32, alias: bool) {
    match kind {
        SourceKind::Byte => patch(img, at, &[t.off as u8]),
        // A selector fixup to a 32-bit object means its flat selector
        // (thunks load FLAT DS this way); with the alias flag, its tile.
        SourceKind::Selector16 if !t.is16 && !alias && t.flat_sel != 0 => patch(img, at, &t.flat_sel.to_le_bytes()),
        SourceKind::Selector16 => patch(img, at, &t.sel.to_le_bytes()),
        SourceKind::Pointer1616 => {
            patch(img, at, &t.off.to_le_bytes());
            patch(img, at + 2, &t.sel.to_le_bytes());
        }
        SourceKind::Offset16 => patch(img, at, &t.off.to_le_bytes()),
        SourceKind::Pointer1632 => {
            let (off, sel) = if t.is16 { (t.off as u32, t.sel) } else { (t.flat, t.flat_sel) };
            patch(img, at, &off.to_le_bytes());
            patch(img, at + 4, &sel.to_le_bytes());
        }
        SourceKind::Offset32 => patch(img, at, &t.flat.to_le_bytes()),
        SourceKind::Relative32 => {
            let rel = t.flat.wrapping_sub(src_flat.wrapping_add(4));
            patch(img, at, &rel.to_le_bytes());
        }
    }
}
