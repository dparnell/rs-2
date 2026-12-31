//! Loading 32-bit linear executables (LX).

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use os2_exe::lx::{self, mflags, oflags, Entry, SourceKind};

use super::{err, Export, Format, ImportBy, Imports, Module, Object, Pending, Start, Target};
use crate::mm::phys;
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

    // An object's contents, fixed up, into `img` (`img_len` bytes, zeros
    // past its loaded pages).
    let ps = h.page_size as usize;
    let img_len = |o: &lx::Object| (o.virtual_size as usize).max(o.page_count as usize * ps).next_multiple_of(PAGE as usize).max(PAGE as usize);
    // The imports the fixups of an EXE's shared code use, while it is built
    // (KeptExe::imports).
    let recording = core::cell::Cell::new(false);
    let used = core::cell::RefCell::new(BTreeMap::<(u16, ImportKey), Target>::new());
    let contents = |oi: usize, o: &lx::Object, img: &mut dyn Image| -> Result<(), u32> {
        for i in 0..o.page_count {
            let at = i as usize * ps;
            m.load_page(o.page_index + i, img.span(at, ps)).map_err(|_| err::BAD_EXE_FORMAT)?;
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
                        if recording.get() {
                            used.borrow_mut().insert((module, ImportKey::Ordinal(ordinal)), t);
                        }
                        add(t, f.additive)
                    }
                    lx::Target::ImportName { module, name_offset } => {
                        let name = m.import_proc_name(name_offset).map(s).map_err(|_| err::BAD_EXE_FORMAT)?;
                        let t = imports.target(module, ImportBy::Name(&name)).map_err(|e| {
                            crate::trace!("loader: {}: import {} not found", path, name);
                            super::set_fail(import_names.get(module as usize - 1).map(|s| s.as_str()).unwrap_or("?"));
                            e
                        })?;
                        if recording.get() {
                            used.borrow_mut().insert((module, ImportKey::Name(name)), t);
                        }
                        add(t, f.additive)
                    }
                };
                let page_off = pi as isize * ps as isize;
                if let (true, lx::Target::Internal { object, offset }) = (f.chained, f.target) {
                    let start = page_off as usize;
                    let page = img.span(start, ps);
                    let first = f.sources.first().copied().unwrap_or(-1);
                    for (src, off) in lx::fixup_chain(page, first, offset) {
                        let t = target_in(object as usize - 1, off.wrapping_add(f.additive));
                        let at = page_off + src as isize;
                        let src_flat = bases[oi].0 as i64 + at as i64;
                        apply(img, at, f.kind, &t, src_flat as u32, f.alias);
                    }
                    continue;
                }
                for &src in &f.sources {
                    let at = page_off + src as isize;
                    let src_flat = bases[oi].0 as i64 + at as i64;
                    apply(img, at, f.kind, &t, src_flat as u32, f.alias);
                }
            }
        }
        Ok(())
    };

    // Place the objects, one after the other: a large one is in memory
    // only once, and none while the imports load.
    let mut objects = Vec::with_capacity(lxobjs.len());
    // An EXE's code objects, shared by its instances: kept from an earlier
    // load if nothing they were made from has changed, else made now.
    let mut kept = if dll { None } else { KeptExe::take(path, &data, &bases, &imports) };
    let mut made: Vec<(usize, Arc<SharedMem>)> = Vec::new();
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
            let mut img = super::zeroed(img_len(o))?;
            contents(i, o, &mut img)?;
            img.truncate(size as usize);
            let shared = o.flags & oflags::SHARED != 0 || o.flags & oflags::WRITE == 0;
            if shared {
                // Writable shared data: its loaded contents, to start over
                // from when the module is loaded again after it was let go
                // everywhere (loader::load_global).
                if o.flags & oflags::WRITE != 0 {
                    let mut copy = super::zeroed(img.len())?;
                    copy.copy_from_slice(&img);
                    obj.pristine = Some(Arc::new(copy));
                }
                obj.shared = Some(SharedMem::filled(base, size, prot, img).ok_or(err::NOT_ENOUGH_MEMORY)?);
            } else {
                obj.pristine = Some(Arc::new(img));
            }
        } else if let Some(sm) = (o.flags & (oflags::EXEC | oflags::WRITE) == oflags::EXEC && ps == PAGE as usize)
            .then(|| -> Result<Arc<SharedMem>, u32> {
                if let Some(sm) = kept.as_ref().and_then(|k| k.object(i)) {
                    return Ok(sm);
                }
                let mut fr = Frames::new(img_len(o) / PAGE as usize, o.page_count as usize).ok_or(err::NOT_ENOUGH_MEMORY)?;
                recording.set(true);
                let r = contents(i, o, &mut fr);
                recording.set(false);
                r?;
                let sm = fr.into_shared(base, size, prot);
                made.push((i, sm.clone()));
                Ok(sm)
            })
            .transpose()?
        {
            let sp = space.as_deref_mut().unwrap();
            sp.map_shared(sm, prot, seg);
            if let Some(l) = limit {
                sp.set_seg_limit(base, l);
            }
        } else {
            let sp = space.as_deref_mut().unwrap();
            sp.alloc(size, prot | pag::COMMIT, seg, Some(base)).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
            if let Some(l) = limit {
                sp.set_seg_limit(base, l);
            }
            // Built in frames of their own, which become the process's
            // pages as they are, instead of in a buffer copied there. Pages
            // that are all zeros (uninitialised data, the stack object) are
            // left to come in on first use: the object is committed, so they
            // are zero-filled then.
            let len = img_len(o);
            match Frames::new(len / PAGE as usize, o.page_count as usize).filter(|_| ps == PAGE as usize) {
                Some(mut fr) => {
                    contents(i, o, &mut fr)?;
                    fr.hand_over(sp, base, size)?;
                }
                None => {
                    let mut img = super::zeroed(len)?;
                    contents(i, o, &mut img)?;
                    img.truncate(size as usize);
                    poke_nonzero(sp, base, &img)?;
                }
            }
        }
        objects.push(obj);
    }

    if !made.is_empty() {
        kept = Some(KeptExe::new(path, &data, &bases, used.take(), made));
    }
    if let Some(k) = kept {
        k.put();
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

/// An import as a fixup names it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ImportKey {
    Ordinal(u32),
    Name(String),
}

/// The fixed-up code objects (LX) or segments (NE) of a program loaded
/// before, for its next instances (OS/2 shares an EXE's code between its
/// instances too). They
/// are what loading would make again as long as the file, the objects'
/// addresses and what each import the fixups use resolves to are the
/// same (a DLL loaded again may be elsewhere).
pub(super) struct KeptExe {
    path: String,
    file: Arc<[u8]>,
    bases: Vec<(u32, u32)>,
    imports: Vec<((u16, ImportKey), Target)>,
    objects: Vec<(usize, Arc<SharedMem>)>,
    pages: usize,
}

/// Programs kept, the one used last at the end.
static KEPT_EXES: crate::sync::SpinLock<Vec<KeptExe>> = crate::sync::SpinLock::new(Vec::new());
const KEPT_MAX: usize = 32;

impl KeptExe {
    pub(super) fn new(path: &str, data: &Arc<[u8]>, bases: &[(u32, u32)], used: BTreeMap<(u16, ImportKey), Target>, objects: Vec<(usize, Arc<SharedMem>)>) -> KeptExe {
        let pages = objects.iter().map(|(_, s)| (s.size / PAGE) as usize).sum();
        KeptExe {
            path: path.to_ascii_uppercase(),
            file: data.clone(),
            bases: bases.to_vec(),
            imports: used.into_iter().collect(),
            objects,
            pages,
        }
    }

    /// What was kept of the program `path` if it can be used for this
    /// load; what cannot is dropped.
    pub(super) fn take(path: &str, data: &Arc<[u8]>, bases: &[(u32, u32)], imports: &Imports) -> Option<KeptExe> {
        let k = {
            let mut l = KEPT_EXES.lock();
            let i = l.iter().position(|k| k.path.eq_ignore_ascii_case(path))?;
            l.remove(i)
        };
        let same = k.bases == bases
            && same_bytes(&k.file, data)
            && k.imports.iter().all(|((m, by), t)| {
                let r = match by {
                    ImportKey::Ordinal(o) => imports.target(*m, ImportBy::Ordinal(*o)),
                    ImportKey::Name(n) => imports.target(*m, ImportBy::Name(n)),
                };
                r.is_ok_and(|r| r == *t)
            });
        same.then_some(k)
    }

    pub(super) fn object(&self, i: usize) -> Option<Arc<SharedMem>> {
        self.objects.iter().find(|o| o.0 == i).map(|o| o.1.clone())
    }

    /// Keep it, the last used, within the limits (programs, and frames:
    /// 1/64 of memory).
    pub(super) fn put(self) {
        let mut l = KEPT_EXES.lock();
        l.push(self);
        let cap = (phys::total_frames() / 64) as usize;
        while l.len() > KEPT_MAX || (l.len() > 1 && l.iter().map(|k| k.pages).sum::<usize>() > cap) {
            l.remove(0);
        }
    }
}

/// Forget the programs kept (memory is short).
pub fn drop_kept_exes() -> usize {
    let gone = core::mem::take(&mut *KEPT_EXES.lock());
    gone.iter().map(|k| k.pages).sum()
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    if core::ptr::eq(a, b) {
        return true;
    }
    a.chunks(8).zip(b.chunks(8)).all(|(x, y)| match (<[u8; 8]>::try_from(x), <[u8; 8]>::try_from(y)) {
        (Ok(x), Ok(y)) => u64::from_ne_bytes(x) == u64::from_ne_bytes(y),
        _ => x == y,
    })
}

/// Where an object is built: a buffer, or the frames that become its pages.
trait Image {
    /// `len` bytes at `at`, within one page.
    fn span(&mut self, at: usize, len: usize) -> &mut [u8];
    fn patch(&mut self, at: isize, bytes: &[u8]);
}

impl Image for Vec<u8> {
    fn span(&mut self, at: usize, len: usize) -> &mut [u8] {
        let n = self.len();
        &mut self[at.min(n)..(at + len).min(n)]
    }
    fn patch(&mut self, at: isize, bytes: &[u8]) {
        super::patch(self, at, bytes)
    }
}

/// An object's pages, each in a frame of its own (not mapped in the
/// kernel: seen through the direct map).
struct Frames(Vec<Option<u64>>);

impl Frames {
    /// `pages` pages, the first `loaded` of them with frames (not zeroed:
    /// load_page fills them); None when memory is short.
    fn new(pages: usize, loaded: usize) -> Option<Frames> {
        let mut fr = Frames(Vec::new());
        fr.0.try_reserve_exact(pages).ok()?;
        for i in 0..pages {
            let f = if i < loaded { Some(phys::alloc_user_unzeroed()?) } else { None };
            fr.0.push(f);
        }
        Some(fr)
    }

    fn page(&self, i: usize) -> Option<&mut [u8]> {
        let f = (*self.0.get(i)?)?;
        Some(unsafe { core::slice::from_raw_parts_mut(phys::phys_to_virt(f), PAGE as usize) })
    }

    /// A shared object of these pages (`size` bytes at `base`): pages of
    /// zeros get a frame when first touched.
    fn into_shared(mut self, base: u32, size: u32, prot: u32) -> Arc<SharedMem> {
        let n = (size / PAGE) as usize;
        let mut frames = alloc::vec![0u64; n];
        for i in 0..n.min(self.0.len()) {
            if self.page(i).is_some_and(|p| p.iter().any(|&b| b != 0)) {
                frames[i] = self.0[i].take().unwrap();
            }
        }
        Arc::new(SharedMem {
            base,
            size,
            name: None,
            flags: prot,
            frames: crate::sync::SpinLock::new(frames),
            pages: crate::sync::SpinLock::new(alloc::vec![vm::PageState::Committed; n]),
            device: false,
            arena: false,
        })
    }

    /// The pages that are not all zeros become the process's at `base`
    /// (`size` bytes); the rest are freed.
    fn hand_over(mut self, sp: &mut AddressSpace, base: u32, size: u32) -> Result<(), u32> {
        for i in 0..self.0.len() {
            let Some(f) = self.0[i] else { continue };
            let page = self.page(i).unwrap();
            if i as u32 * PAGE >= size || page.iter().all(|&b| b == 0) {
                continue;
            }
            let va = base + i as u32 * PAGE;
            if sp.give_page(va, f) {
                self.0[i] = None;
            } else if !sp.poke_bytes(va, page) {
                return Err(err::NOT_ENOUGH_MEMORY);
            }
        }
        Ok(())
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        for f in self.0.iter().flatten() {
            phys::free(*f);
        }
    }
}

impl Image for Frames {
    fn span(&mut self, at: usize, len: usize) -> &mut [u8] {
        let (i, off) = (at / PAGE as usize, at % PAGE as usize);
        match self.page(i) {
            Some(p) => &mut p[off..(off + len).min(PAGE as usize)],
            None => &mut [],
        }
    }
    fn patch(&mut self, at: isize, bytes: &[u8]) {
        for (k, &b) in bytes.iter().enumerate() {
            let p = at + k as isize;
            if p < 0 || p as usize >= self.0.len() * PAGE as usize {
                continue;
            }
            let i = p as usize / PAGE as usize;
            // (A fixup that runs over into a page past the loaded ones.)
            if self.0[i].is_none() {
                match phys::alloc_user() {
                    Some(f) => self.0[i] = Some(f),
                    None => continue,
                }
            }
            self.page(i).unwrap()[p as usize % PAGE as usize] = b;
        }
    }
}

/// Copy the pages of `img` that are not all zeros to `base`.
pub(super) fn poke_nonzero(sp: &mut AddressSpace, base: u32, img: &[u8]) -> Result<(), u32> {
    for (i, page) in img.chunks(PAGE as usize).enumerate() {
        if page.iter().any(|&b| b != 0) && !sp.poke_bytes(base + i as u32 * PAGE, page) {
            return Err(err::NOT_ENOUGH_MEMORY);
        }
    }
    Ok(())
}

fn apply(img: &mut dyn Image, at: isize, kind: SourceKind, t: &Target, src_flat: u32, alias: bool) {
    match kind {
        SourceKind::Byte => img.patch(at, &[t.off as u8]),
        // A selector fixup to a 32-bit object means its flat selector
        // (thunks load FLAT DS this way); with the alias flag, its tile.
        SourceKind::Selector16 if !t.is16 && !alias && t.flat_sel != 0 => img.patch(at, &t.flat_sel.to_le_bytes()),
        SourceKind::Selector16 => img.patch(at, &t.sel.to_le_bytes()),
        SourceKind::Pointer1616 => {
            img.patch(at, &t.off.to_le_bytes());
            img.patch(at + 2, &t.sel.to_le_bytes());
        }
        SourceKind::Offset16 => img.patch(at, &t.off.to_le_bytes()),
        SourceKind::Pointer1632 => {
            let (off, sel) = if t.is16 { (t.off as u32, t.sel) } else { (t.flat, t.flat_sel) };
            img.patch(at, &off.to_le_bytes());
            img.patch(at + 4, &sel.to_le_bytes());
        }
        SourceKind::Offset32 => img.patch(at, &t.flat.to_le_bytes()),
        SourceKind::Relative32 => {
            let rel = t.flat.wrapping_sub(src_flat.wrapping_add(4));
            img.patch(at, &rel.to_le_bytes());
        }
    }
}
