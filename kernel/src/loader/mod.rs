//! Module loader: executables and dynamic link libraries.
//!
//! A DLL is loaded once system-wide. Its objects are placed in the shared
//! arena so they have the same address in every process; fixups are applied
//! once to a pristine image. Shared objects (code, read-only and `SHARED`
//! data) are backed by one [`SharedMem`]; every process that attaches gets a
//! private copy of the pristine instance data at the same address.
//!
//! Executables are loaded into the private arena of their process.

pub mod gate;
mod elfload;
mod lxload;
pub use lxload::drop_kept_exes;
mod neload;
pub mod peload;
mod peload64;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::sync::SpinLock;
use crate::vm::{AddressSpace, SegKind, SharedMem};

/// OS/2 error codes used by the loader.
pub mod err {
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const PATH_NOT_FOUND: u32 = 3;
    pub const NOT_ENOUGH_MEMORY: u32 = 8;
    pub const BAD_FORMAT: u32 = 11;
    pub const INVALID_ORDINAL: u32 = 182;
    pub const INVALID_MODULETYPE: u32 = 190;
    pub const INVALID_EXE_SIGNATURE: u32 = 191;
    pub const EXE_MARKED_INVALID: u32 = 192;
    pub const BAD_EXE_FORMAT: u32 = 193;
    pub const INVALID_NAME: u32 = 123;
    pub const MOD_NOT_FOUND: u32 = 126;
    pub const PROC_NOT_FOUND: u32 = 127;
    pub const INVALID_SEGMENT_NUMBER: u32 = 180;
    pub const RELOC_CHAIN_XEEDS_SEGLIM: u32 = 201;
}

/// Where an exported entry point lives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    /// Flat linear address.
    pub flat: u32,
    /// 16:16 form (tiled alias for 32-bit targets).
    pub sel: u16,
    pub off: u16,
    /// Selector for a 16:32 pointer (flat code or data selector).
    pub flat_sel: u16,
    /// The target is in a 16-bit segment.
    pub is16: bool,
}

impl Target {
    pub fn flat32(addr: u32, code: bool) -> Self {
        Target {
            flat: addr,
            sel: crate::vm::tile_selector(addr),
            off: addr as u16,
            flat_sel: if code { crate::arch::gdt::USER_CS } else { crate::arch::gdt::USER_DS },
            is16: false,
        }
    }

    pub fn far16(sel: u16, off: u16, flat: u32) -> Self {
        Target { flat, sel, off, flat_sel: crate::arch::gdt::USER_CS, is16: true }
    }

    pub fn constant(v: u16) -> Self {
        Target { flat: v as u32, sel: 0, off: v, flat_sel: 0, is16: true }
    }

    /// A 32-bit absolute value (an entry in no object).
    pub fn absolute(v: u32) -> Self {
        Target { flat: v, sel: 0, off: v as u16, flat_sel: 0, is16: false }
    }
}

#[derive(Clone, Debug)]
pub enum Export {
    None,
    At(Target),
    /// Forwarded to another module by ordinal or by name.
    ForwardOrdinal { module: String, ordinal: u32 },
    ForwardName { module: String, name: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// Implemented by the kernel through the API gate.
    Virtual,
    Lx,
    Ne,
    /// A 64-bit module (ELF64, docs/API64.md).
    Elf64,
    /// A 32-bit Windows module (PE32, docs/WIN32.md).
    Pe,
    /// A 64-bit Windows module (PE32+, docs/WIN64.md).
    Pe64,
}

impl Format {
    /// A module of 64-bit code, in the 64-bit modules' namespace.
    pub fn is64(self) -> bool {
        matches!(self, Format::Elf64 | Format::Pe64)
    }
}

pub use elfload::{is_elf64, resource as elf_resource};
pub use peload64::is_pe64;

/// A loaded object (LX) or segment (NE).
pub struct Object {
    pub base: u32,
    pub size: u32,
    /// Protection flags (`vm::pag::*`).
    pub prot: u32,
    pub seg: SegKind,
    pub is16: bool,
    pub code: bool,
    /// Explicit segment limit for 16-bit segments.
    pub limit: Option<u32>,
    /// Shared backing (DLL shared objects).
    pub shared: Option<Arc<SharedMem>>,
    /// Fixed-up initial contents for per-process instance data (and for
    /// writable shared data, see `load_global`).
    pub pristine: Option<Arc<Vec<u8>>>,
}

impl Object {
    pub fn selector(&self) -> u16 {
        crate::vm::tile_selector(self.base)
    }
}

/// Where execution starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Start {
    pub entry: Target,
    pub stack: Target,
    /// Auto data segment / object (0-based index), if any.
    pub autodata: Option<usize>,
    /// Size of the automatic data segment (16-bit), 0 = 64K.
    pub autodata_size: u32,
    /// A Windows program (docs/WIN16.md): its local heap and stack sizes,
    /// which it gets in CX and BX at the start for InitTask.
    pub windows: Option<(u16, u16)>,
}

pub struct Module {
    pub hmte: u16,
    /// Module name (upper case), as used in import tables.
    pub name: String,
    /// Full path of the file.
    pub path: String,
    /// Loaded by its path (OS/2's CLASS_SPECIFIC): imports and loads by
    /// name do not find it. Python's `lib-dynload\\bz2.pyd` has the internal
    /// name of the `BZ2.DLL` it imports.
    pub specific: bool,
    pub format: Format,
    pub is_dll: bool,
    pub is16: bool,
    /// `lx::mflags` / `ne::flags` translated to an application type.
    pub app_type: u32,
    pub objects: Vec<Object>,
    /// Index `ordinal - 1`.
    pub exports: Vec<Export>,
    pub names: BTreeMap<String, u16>,
    pub imports: Vec<Arc<Module>>,
    /// Modules this one imports that were still loading when it was
    /// loaded (circular references, see [`Pending`]): added once they are
    /// loaded. [`Module::deps`] is both lists.
    pub cyclic: SpinLock<Vec<Arc<Module>>>,
    pub start: Option<Start>,
    /// DLL initialisation entry, if the module wants it.
    pub init: Option<Start>,
    pub per_process_init: bool,
    /// LX: call the init/term routine with flag 1 when each process ends.
    pub per_process_term: bool,
    /// Global (once per system) initialisation has run.
    pub global_init_done: core::sync::atomic::AtomicBool,
    /// 64-bit modules: thread-local storage (elfload.rs).
    pub tls: Tls64,
    /// Kept for resources.
    pub image: Option<Arc<[u8]>>,
    /// Of a large LX file, which is not kept in `image`.
    pub file_sum: Option<FileSum>,
}

/// What a 64-bit module's thread-local storage needs (docs/STD64.md).
#[derive(Default)]
pub struct Tls64 {
    /// The address of the module's `RS2_MODULE`, the value of
    /// R_X86_64_DTPMOD64 relocations for its variables.
    pub module: Option<u32>,
    /// The size and alignment of its block.
    pub size: u64,
    pub align: u64,
    /// Exported thread-local variables: offsets in the module's block.
    pub symbols: BTreeMap<String, u64>,
    /// A program's `RS2_THREAD_START(param, pfn)`, where its threads start.
    pub thread_start: Option<u32>,
}

impl Module {
    /// A module without contents (the kernel's API modules).
    fn empty(hmte: u16, name: String, path: String) -> Module {
        Module {
            hmte,
            name,
            path,
            specific: false,
            format: Format::Virtual,
            is_dll: true,
            is16: false,
            app_type: 0,
            objects: Vec::new(),
            exports: Vec::new(),
            names: BTreeMap::new(),
            imports: Vec::new(),
            cyclic: SpinLock::new(Vec::new()),
            start: None,
            init: None,
            per_process_init: false,
            per_process_term: false,
            global_init_done: core::sync::atomic::AtomicBool::new(true),
            tls: Default::default(),
            image: None,
            file_sum: None,
        }
    }

    /// The program of a process the loader did not load: a Linux one.
    pub fn foreign(name: String, path: String) -> Arc<Module> {
        Arc::new(Module { is_dll: false, ..Module::empty(0, name, path) })
    }

    /// What is still asked about the program of an ended process (its name,
    /// path and type), without its image and the DLLs it imports.
    pub fn stand_in(&self) -> Module {
        Module {
            format: self.format,
            is_dll: self.is_dll,
            is16: self.is16,
            app_type: self.app_type,
            ..Module::empty(self.hmte, self.name.clone(), self.path.clone())
        }
    }

    /// The modules this one imports: its import table's, and those of a
    /// circular reference that were added later.
    pub fn deps(&self) -> Vec<Arc<Module>> {
        let mut v = self.imports.clone();
        v.extend(self.cyclic.lock().iter().cloned());
        v
    }

    /// Resolve an export by ordinal, following forwarders.
    pub fn resolve_ordinal(&self, ordinal: u32, depth: u32) -> Result<Target, u32> {
        if self.format == Format::Virtual {
            let m = gate::module_index(&self.name).ok_or(err::INVALID_ORDINAL)?;
            if ordinal == 0 || ordinal >= gate::ORDINALS {
                return Err(err::INVALID_ORDINAL);
            }
            // Absolute exports: THK32R3DS (295) and DOS32FLATDS (370), the
            // flat data selector used by 16->32 thunks.
            if m == 0 && (ordinal == 295 || ordinal == 370) {
                return Ok(Target::constant(crate::arch::gdt::USER_DS));
            }
            // DOSHUGESHIFT (135) and DOSHUGEINCR (136): tiled selectors of
            // a huge segment are 8 apart.
            if m == 0 && ordinal == 135 {
                return Ok(Target::constant(3));
            }
            if m == 0 && ordinal == 136 {
                return Ok(Target::constant(8));
            }
            // DOSCALLS' other constants (the "?" imports of kLIBC's
            // dos-data.imp): DosMaxPathLen (214), DosPageSize (215), the
            // local (216) and global (217) information segments' tiled
            // selectors (programs turn them into flat pointers),
            // DosFlatCS (369) and DOS32TIB (419), the TIB selector.
            if m == 0 {
                let v = match ordinal {
                    214 => Some(260),
                    215 => Some(crate::vm::PAGE as u16),
                    // Each thread's own copy (mm::tlm), so that tidCurrent
                    // is right with threads on several CPUs.
                    216 => Some(crate::vm::tile_selector(crate::mm::tlm::LIS_BASE)),
                    217 => Some(crate::vm::tile_selector(crate::infoseg::base())),
                    369 => Some(crate::arch::gdt::USER_CS),
                    419 => Some(crate::arch::gdt::TIB_SEL),
                    _ => None,
                };
                if let Some(v) = v {
                    return Ok(Target::constant(v));
                }
            }
            let a = gate::slot_address(m, ordinal);
            // Kernel APIs reachable both flat and 16:16.
            let mut t = Target::flat32(a, true);
            t.is16 = crate::api::is_16bit(m, ordinal);
            return Ok(t);
        }
        match self.exports.get(ordinal.wrapping_sub(1) as usize) {
            Some(Export::At(t)) => Ok(*t),
            // A forwarder to a DLL still loading (MMPM/2's HHP forwards
            // everything to MMPM, which imports it through FILT): its
            // pending exports.
            Some(Export::ForwardOrdinal { module, ordinal }) if Pending::has(&module_name(module)) => {
                Pending::target(&module_name(module), ImportBy::Ordinal(*ordinal))
            }
            Some(Export::ForwardName { module, name }) if Pending::has(&module_name(module)) => {
                Pending::target(&module_name(module), ImportBy::Name(name))
            }
            Some(Export::ForwardOrdinal { module, ordinal }) if depth < 8 => {
                let m = self.forwarded(module)?;
                m.resolve_ordinal(*ordinal, depth + 1)
            }
            Some(Export::ForwardName { module, name }) if depth < 8 => {
                let m = self.forwarded(module)?;
                m.resolve_name(name, depth + 1)
            }
            _ => Err(err::INVALID_ORDINAL),
        }
    }

    /// The module a forwarder of this one names: a 64-bit DLL's is one too.
    fn forwarded(&self, module: &str) -> Result<Arc<Module>, u32> {
        if self.format == Format::Pe64 { load_for64(module, None) } else { load_global(module) }
    }

    pub fn resolve_name(&self, name: &str, depth: u32) -> Result<Target, u32> {
        let ord = self.ordinal_of(name).ok_or(err::PROC_NOT_FOUND)?;
        self.resolve_ordinal(ord as u32, depth)
    }

    /// `resolve_name` for 64-bit code: an API module's 64-bit functions
    /// first, and never a 16-bit entry.
    pub fn resolve_name64(&self, name: &str) -> Result<Target, u32> {
        if self.format != Format::Virtual {
            return self.resolve_name(name, 0);
        }
        if let Some(o) = crate::api::names::ordinal64(&self.name, name) {
            return self.resolve_ordinal(o as u32, 0);
        }
        self.resolve_name(name, 0).and_then(|t| if t.is16 { Err(err::PROC_NOT_FOUND) } else { Ok(t) })
    }

    pub fn ordinal_of(&self, name: &str) -> Option<u16> {
        if self.format == Format::Virtual {
            return crate::api::names::ordinal(&self.name, name);
        }
        self.names.get(name).copied().or_else(|| {
            // Import names are matched case-sensitively first, then without
            // case (16-bit names are upper case).
            self.names.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, &v)| v)
        })
    }
}

// ---- The loader lock ----
//
// Loading is check-then-act over several tables (is the module loaded? read
// it, register it; is it in use? reset its data; PENDING and WAITING while
// its imports load) with disk reads in between, so one load runs at a time,
// as under IBM's loader semaphore. The lock sleeps and is recursive: a load
// loads its imports. Held from the lookup until the module is attached and
// recorded in the process that wanted it (exec, DosLoadModule), so a load
// on another CPU does not take it for unused meanwhile. Lock order: loader
// lock before the file systems' and every spin lock.

static LOADER: crate::sync::RecursiveLock = crate::sync::RecursiveLock::new();

/// Take the loader lock (again, if this thread holds it).
pub fn lock() -> crate::sync::RecursiveGuard<'static> {
    LOADER.lock()
}

struct Registry {
    modules: Vec<Arc<Module>>,
    next_hmte: u16,
}

static REGISTRY: SpinLock<Registry> = SpinLock::new(Registry { modules: Vec::new(), next_hmte: 0x100 });

fn alloc_hmte() -> u16 {
    let mut r = REGISTRY.lock();
    // Handles of programs that ended are reused (after wrapping around).
    loop {
        let h = r.next_hmte;
        r.next_hmte = if h == 0xfff0 { 0x100 } else { h + 1 };
        if !r.modules.iter().any(|m| m.hmte == h) {
            return h;
        }
    }
}

pub fn find_loaded(name: &str) -> Option<Arc<Module>> {
    let r = REGISTRY.lock();
    let named = |m: &&Arc<Module>| m.name.eq_ignore_ascii_case(name);
    r.modules.iter().filter(named).find(|m| !m.specific).or(r.modules.iter().find(named)).cloned()
}

/// A loaded DLL of that module name (not a program's executable: java.exe
/// is JAVA, and zip.dll imports java.dll).
pub fn find_loaded_dll(name: &str) -> Option<Arc<Module>> {
    let r = REGISTRY.lock();
    let named = |m: &&Arc<Module>| m.is_dll && m.name.eq_ignore_ascii_case(name);
    r.modules.iter().filter(named).find(|m| !m.specific).or(r.modules.iter().find(named)).cloned()
}

/// load_exe is at work: the current process is the new program's parent,
/// whose DLLs are not the program's. (Kept under the loader lock.)
static EXEC: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The DLL of that module name the current process uses, if any. A Win32
/// DLL's import means that one, as on Windows: with two Java runtimes
/// running (Oracle's installer and what it installed), each ZIP.DLL wants
/// its own JVM.DLL.
pub fn find_in_process(name: &str) -> Option<Arc<Module>> {
    fn find(m: &Arc<Module>, name: &str, seen: &mut Vec<u16>) -> Option<Arc<Module>> {
        if seen.contains(&m.hmte) {
            return None;
        }
        seen.push(m.hmte);
        if m.is_dll && m.name.eq_ignore_ascii_case(name) {
            return Some(m.clone());
        }
        m.deps().iter().find_map(|d| find(d, name, seen))
    }
    if EXEC.load(core::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let p = crate::task::sched::current_opt().and_then(|t| t.process())?;
    let mut seen = Vec::new();
    find(&p.exe(), name, &mut seen).or_else(|| {
        let loaded: Vec<Arc<Module>> = p.loaded.lock().iter().map(|(m, _)| m.clone()).collect();
        loaded.iter().find_map(|m| find(m, name, &mut seen))
    })
}

/// A loaded DLL by the path of its file.
pub fn find_loaded_path(path: &str) -> Option<Arc<Module>> {
    let same = |m: &str| m.len() == path.len() && m.bytes().zip(path.bytes()).all(|(x, y)| {
        let f = |c: u8| if c == b'/' { b'\\' } else { c.to_ascii_uppercase() };
        f(x) == f(y)
    });
    REGISTRY.lock().modules.iter().find(|m| m.is_dll && same(&m.path)).cloned()
}

/// Give up the PE DLLs in `lo..hi` that no process uses, so a DLL that
/// cannot move gets its base there: false when one of them is in use.
/// Windows unloads a DLL its last user frees; rs2 keeps them, and
/// InstallShield's _SETUP.DLL (no relocations, base 0x10000000) from one
/// setup (Delphi 7's JRE) would otherwise keep the next (VisiBroker's)
/// from loading. Processes that freed it still have its pages mapped:
/// they go too.
pub fn evict_unused(lo: u32, hi: u32) -> bool {
    let hit: Vec<Arc<Module>> = REGISTRY
        .lock()
        .modules
        .iter()
        .filter(|m| m.is_dll && m.format == Format::Pe && m.objects.iter().any(|o| o.base < hi && lo < o.base + o.size))
        .cloned()
        .collect();
    if hit.is_empty() || hit.iter().any(in_use) {
        return false;
    }
    REGISTRY.lock().modules.retain(|x| !hit.iter().any(|m| Arc::ptr_eq(x, m)));
    for p in crate::task::process::all() {
        let mut sp = p.space.lock();
        for o in hit.iter().flat_map(|m| m.objects.iter()) {
            let _ = sp.free(o.base);
        }
    }
    for m in &hit {
        crate::trace!("loader: {} ({}) unloaded: nothing uses it and its range is wanted", m.name, m.path);
        for o in &m.objects {
            crate::vm::release_shared(o.base);
        }
    }
    true
}

/// Is the file at `path` the image of a running program, or of a 32-bit
/// DLL a process uses? OS/2 and Windows keep such a file from being
/// written or deleted (32: sharing violation). InstallShield 5's _ISDEL
/// opens the setup engine for writing to learn whether it has ended, and
/// deletes the setup files once it has. 16-bit DLLs are left alone (Delphi
/// rewrites COMPLIB.DCL while it is loaded).
pub fn image_in_use(path: &str) -> bool {
    if find_loaded_exe_path(path).is_some() {
        return true;
    }
    find_loaded_path(path).is_some_and(|m| m.format != Format::Ne && in_use(&m))
}

/// Whether a live process runs a program or uses a DLL from drive `d`
/// (0: A:), which therefore cannot be taken away.
pub fn drive_in_use(d: u8) -> bool {
    let on = |m: &Arc<Module>| matches!(m.path.as_bytes(), [l, b':', ..] if l.to_ascii_uppercase() == b'A' + d);
    let here: Vec<Arc<Module>> = REGISTRY.lock().modules.iter().filter(|m| on(m)).cloned().collect();
    here.iter().any(in_use)
}

/// A running program's executable by the path of its file, the newest
/// when several processes run it.
pub fn find_loaded_exe_path(path: &str) -> Option<Arc<Module>> {
    let same = |m: &str| m.len() == path.len() && m.bytes().zip(path.bytes()).all(|(x, y)| {
        let f = |c: u8| if c == b'/' { b'\\' } else { c.to_ascii_uppercase() };
        f(x) == f(y)
    });
    REGISTRY.lock().modules.iter().rev().find(|m| !m.is_dll && same(&m.path)).cloned()
}

/// Every module loaded in the system (DosQuerySysState).
pub fn all_modules() -> Vec<Arc<Module>> {
    REGISTRY.lock().modules.clone()
}

/// The same for a report from an interrupt: none while the list is in use.
pub fn try_modules() -> Vec<Arc<Module>> {
    REGISTRY.try_lock().map_or(Vec::new(), |r| r.modules.clone())
}

pub fn by_handle(hmte: u16) -> Option<Arc<Module>> {
    REGISTRY.lock().modules.iter().find(|m| m.hmte == hmte).cloned()
}

fn register(m: Arc<Module>) {
    REGISTRY.lock().modules.push(m);
}

/// A process ended: its executable module goes away (DLLs stay loaded).
pub fn unregister_exe(m: &Arc<Module>) {
    if !m.is_dll {
        REGISTRY.lock().modules.retain(|x| !Arc::ptr_eq(x, m));
    }
}

pub fn init() {
    gate::init();
    // Thread-local memory's range, kept free in every address space.
    crate::vm::reserve_shared(crate::mm::tlm::TLM_SIZE, Some(crate::mm::tlm::TLM_BASE)).expect("thread-local memory range");
    for name in gate::MODULES {
        register(Arc::new(Module::empty(alloc_hmte(), name.to_string(), alloc::format!("<kernel>\\{name}"))));
    }
}

/// Module name from a path or import reference: base name without the
/// extension, upper case.
pub fn module_name(s: &str) -> String {
    let base = s.rsplit(['\\', '/', ':']).next().unwrap_or(s);
    let base = base.split('.').next().unwrap_or(base);
    let up = base.to_ascii_uppercase();
    // DOSCALL1.DLL is where OS/2 implements DOSCALLS; here both are the
    // kernel's API module.
    if up == "DOSCALL1" { String::from("DOSCALLS") } else { up }
}

/// Name of the module behind the last load failure (what DosLoadModule and
/// DosExecPgm report in their failure-name buffer).
static FAIL_NAME: SpinLock<Option<String>> = SpinLock::new(None);

pub fn set_fail(name: &str) {
    *FAIL_NAME.lock() = Some(module_name(name));
}

/// Take the recorded failing module name.
pub fn take_fail() -> Option<String> {
    FAIL_NAME.lock().take()
}

/// Load (or find) a DLL system-wide without attaching it anywhere. A
/// program of the same name is not it: OS/2's PMFORMAT.EXE loads
/// PMFORMAT.DLL for its resources by that name.
///
/// As in OS/2 (_ldrFindModule's classes), a name finds the modules that
/// were found by name, and a path the module of that file: a DLL loaded by
/// its path may have the name of another, and both stay loaded.
pub fn load_global(name: &str) -> Result<Arc<Module>, u32> {
    let _l = lock();
    let mname = module_name(name);
    let by_path = name.contains(['\\', '/', ':']);
    let found = {
        let r = REGISTRY.lock();
        // 64-bit modules are another namespace (load_global64).
        let named = |m: &&Arc<Module>| m.is_dll && !m.format.is64() && m.name.eq_ignore_ascii_case(&mname);
        let m = if by_path {
            // The kernel's API modules have no file.
            r.modules.iter().filter(named).find(|m| m.format == Format::Virtual)
        } else {
            r.modules.iter().filter(named).find(|m| !m.specific)
        };
        m.cloned()
    }
    .or_else(|| if by_path { find_loaded_path(name).filter(|m| m.format != Format::Pe64) } else { None });
    if let Some(m) = found.and_then(reuse) {
        return Ok(m);
    }
    let (path, data) = match crate::fs::find_module(name) {
        Ok(x) => x,
        Err(e) => {
            // Not on the LIBPATH: one of that name loaded by its path will do.
            let specific = if by_path { None } else { find_loaded_dll(&mname) };
            if let Some(m) = specific {
                return Ok(m);
            }
            crate::trace!("loader: module {name} not found (error {e})");
            set_fail(name);
            return Err(if e == err::FILE_NOT_FOUND { err::MOD_NOT_FOUND } else { e });
        }
    };
    // The LIBPATH led to a file already loaded: by its path, or under an
    // internal name that is not the file's (Open Watcom 2.0's wlink names
    // MYDLL.DLL "MYDLL.DLL"), which a load by name does not find.
    if let Some(m) = find_loaded_path(&path).filter(|m| m.format != Format::Pe64).and_then(reuse) {
        return Ok(m);
    }
    if is_elf64(&data) {
        crate::trace!("loader: {path} is a 64-bit module");
        set_fail(name);
        return Err(err::BAD_EXE_FORMAT);
    }
    let m = load_image(&path, data, true, by_path, None).inspect_err(|e| crate::trace!("loader: {path}: error {e}"))?;
    register(m.clone());
    Pending::loaded(&m);
    Ok(m)
}

/// Load (or find) a 64-bit DLL system-wide (docs/API64.md): the kernel's
/// API modules, or 64-bit DLLs (ELF64, PE32+), found in `\RS2\DLL64` of the boot drive
/// and then along the LIBPATH (files that are not 64-bit are passed over).
/// 64-bit and 32-bit modules of one name are different modules.
pub fn load_global64(name: &str) -> Result<Arc<Module>, u32> {
    load_for64(name, None)
}

/// The same for a module that the file `of` imports: one beside it comes
/// first. The web browser and the JavaScript engine it was built with are
/// together on the CD, and an older engine may be installed, or loaded.
pub fn load_for64(name: &str, of: Option<&str>) -> Result<Arc<Module>, u32> {
    let _l = lock();
    let mname = module_name(name);
    let by_path = name.contains(['\\', '/', ':']);
    let dir = of.filter(|_| !by_path).and_then(|f| f.rfind('\\').map(|i| &f[..i]));
    let found = {
        let r = REGISTRY.lock();
        r.modules
            .iter()
            .find(|m| {
                m.is_dll
                    && m.name.eq_ignore_ascii_case(&mname)
                    && (m.format == Format::Virtual || (m.format.is64() && !m.specific && !by_path))
            })
            .cloned()
    }
    .or_else(|| if by_path { find_loaded_path(name).filter(|m| m.format.is64()) } else { None });
    // One of that name is loaded: from another place than the one beside?
    let mut another = false;
    if let Some(m) = found {
        let beside = dir.filter(|_| m.format.is64()).map(|d| alloc::format!("{d}\\{mname}.DLL"));
        match beside.filter(|b| !b.eq_ignore_ascii_case(&m.path) && crate::fs::exists(b)) {
            Some(b) => match find_loaded_path(&b) {
                Some(m) if m.format.is64() => return Ok(m),
                _ => another = true,
            },
            None => return Ok(m),
        }
    }
    let (path, data) = crate::fs::find_module64(name, dir).map_err(|e| {
        set_fail(name);
        if e == err::FILE_NOT_FOUND { err::MOD_NOT_FOUND } else { e }
    })?;
    if let Some(m) = find_loaded_path(&path).filter(|m| m.format.is64()) {
        return Ok(m);
    }
    if !is_elf64(&data) && !is_pe64(&data) {
        return Err(err::BAD_EXE_FORMAT);
    }
    let m = load_image(&path, data, true, by_path || another, None).inspect_err(|e| crate::trace!("loader: {path}: error {e}"))?;
    register(m.clone());
    if m.format == Format::Pe64 {
        Pending::loaded(&m);
    }
    Ok(m)
}

/// A DLL found loaded, as the next load gets it: None when it must be
/// read from its file again.
fn reuse(m: Arc<Module>) -> Option<Arc<Module>> {
    let used = in_use(&m);
    if crate::api::tracing() {
        crate::trace!("    {} found, in use {used}", m.name);
    }
    // A DLL whose file was written since it was loaded: the new file, under
    // a new handle; programs using the old one keep it. A 16-bit one even
    // while in use (Delphi rebuilds its component library COMPLIB.DCL,
    // frees it and loads it again), any other when no process uses it (a
    // DLL rebuilt between two runs of its program, as OS/2 has discarded
    // it by then).
    if rewritten(&m, !used) {
        REGISTRY.lock().modules.retain(|x| !Arc::ptr_eq(x, &m));
        return None;
    }
    // OS/2 discards a DLL no process uses any more and reads it again on
    // the next load. rs2 keeps it: its shared data starts over and a global
    // init runs again (the C runtime of VisualAge Smalltalk's ABTBMP50.DLL
    // keeps its state there and freed it at termination; Open Watcom's
    // DLLs set up their C runtime's thread data in it).
    if !used {
        reset(&m);
    }
    Some(m)
}

/// `n` zeros for a part of a module, or ERROR_NOT_ENOUGH_MEMORY: the
/// objects of a browser's DLLs are tens of MB (ICUDT.DLL's 28 MB stopped a
/// system with 1 GB), and the system must go on without them.
fn zeroed(n: usize) -> Result<Vec<u8>, u32> {
    let mut v = Vec::new();
    if v.try_reserve_exact(n).is_err() {
        crate::fs::cache::reclaim(n.div_ceil(4096) as u64);
        v.try_reserve_exact(n).map_err(|_| err::NOT_ENOUGH_MEMORY)?;
    }
    v.resize(n, 0);
    Ok(v)
}

/// A module file whose contents are not kept: its size and a sum of them,
/// to know whether it was written since.
pub type FileSum = (u64, u64);

/// LX files larger than this are not kept in memory once loaded.
const KEEP: usize = 1 << 20;

/// What a loaded LX module keeps of its file: the file if it is small or
/// has resources (api::resource looks them up in it), else its sum.
fn keep(data: &Arc<[u8]>, resources: bool) -> (Option<Arc<[u8]>>, Option<FileSum>) {
    if resources || data.len() <= KEEP {
        return (Some(data.clone()), None);
    }
    (None, Some((data.len() as u64, sum(0, data))))
}

/// The sum of some bytes after others with the sum `h`; all pieces but the
/// last are whole 8 bytes.
fn sum(h: u64, b: &[u8]) -> u64 {
    b.chunks(8).fold(h, |h, c| {
        let mut w = [0; 8];
        w[..c.len()].copy_from_slice(c);
        (h ^ u64::from_le_bytes(w)).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29)
    })
}

/// The same of the file `path`; None: it cannot be read.
fn file_sum(path: &str) -> Option<FileSum> {
    let mut buf = zeroed(256 << 10).ok()?;
    let (mut at, mut h) = (0u64, 0);
    loop {
        // (Only the last read is a short one.)
        let n = crate::fs::read_at(path, at, &mut buf).ok()?;
        h = sum(h, &buf[..n]);
        at += n as u64;
        if n < buf.len() {
            return Some((at, h));
        }
    }
}

/// Is a loaded DLL's file no longer what was loaded (a 16-bit one, or any
/// with `any`)?
fn rewritten(m: &Module, any: bool) -> bool {
    if m.format != Format::Ne && !(any && m.format == Format::Lx) {
        return false;
    }
    if let Some(was) = m.file_sum {
        return file_sum(&m.path).is_some_and(|now| now != was);
    }
    let Some(img) = &m.image else { return false };
    crate::fs::read_file(&m.path).is_some_and(|d| d[..] != img[..])
}

/// DLLs whose objects take this much or more are discarded once nothing uses
/// them ([`discard_unused`]).
const LARGE: u64 = 1 << 20;

fn is_large_dll(m: &Module) -> bool {
    m.is_dll && matches!(m.format, Format::Elf64 | Format::Lx) && m.objects.iter().map(|o| o.size as u64).sum::<u64>() >= LARGE
}

/// Discard the large DLLs no process uses any more, as OS/2 does with every
/// DLL. rs2 keeps the small ones for the next program, but the browser's
/// (EGL.DLL, JSENGINE.DLL...) took over 100 MB of memory and, worse, of the
/// shared arena below 512 MB, which 32-bit programs need for their own
/// memory: yum had too little left after the browser had run. A DLL that a
/// process let go of but still has mapped stays until that process ends.
pub fn discard_unused() {
    let _l = lock();
    discard(is_large_dll);
}

/// A program found no room for a large object: discard the Windows DLLs no
/// process uses any more, whatever their size (Windows unloads them with
/// their last user). A Win16 DLL at 128 MB splits the low arena, and a
/// Win32 one that cannot move from its base above 512 MB the high one, and
/// Java's heap needs 256 MB in one piece. True if any went. Does not wait
/// for a module being loaded: its DllMain may be waiting for this thread.
/// The caller must hold no address space's lock.
pub fn discard_for_room() -> bool {
    let Some(_l) = LOADER.try_lock() else { return false };
    discard(|m| {
        let win16 = |b: u32| (crate::vm::WIN16_DLL_BASE..crate::vm::WIN16_DLL_TOP).contains(&b);
        m.is_dll && (m.format == Format::Pe || m.format == Format::Ne && m.objects.iter().any(|o| win16(o.base)))
    })
}

/// Discard the DLLs `which` picks that nothing uses; true if any went.
/// Called with the loader lock held.
fn discard(which: impl Fn(&Module) -> bool) -> bool {
    let mut any = false;
    loop {
        // Only the registry knows it: no process, no importing module, and
        // nobody about to use it (they would hold a reference).
        let idle = |m: &Arc<Module>| which(m) && Arc::strong_count(m) == 1;
        let candidates: Vec<(u16, Vec<u32>)> = {
            let r = REGISTRY.lock();
            r.modules.iter().filter(|m| idle(m)).map(|m| (m.hmte, m.objects.iter().map(|o| o.base).collect())).collect()
        };
        if candidates.is_empty() {
            return any;
        }
        let processes = crate::task::process::all();
        let mapped = |bases: &[u32]| {
            processes.iter().any(|p| {
                let sp = p.space.lock();
                bases.iter().any(|&b| sp.region(b).is_some())
            })
        };
        let free: Vec<u16> = candidates.iter().filter(|(_, b)| !mapped(b)).map(|c| c.0).collect();
        let gone: Vec<Arc<Module>> = {
            let mut r = REGISTRY.lock();
            let (gone, keep) = core::mem::take(&mut r.modules).into_iter().partition(|m| free.contains(&m.hmte) && idle(m));
            r.modules = keep;
            gone
        };
        if gone.is_empty() {
            return any;
        }
        any = true;
        for m in gone {
            crate::trace!("loader: {} ({}) discarded: nothing uses it", m.name, m.path);
            // Shared objects give their addresses back themselves.
            let own: Vec<u32> = m.objects.iter().filter(|o| o.shared.is_none()).map(|o| o.base).collect();
            drop(m);
            for b in own {
                crate::vm::release_shared(b);
            }
        }
        // (What only those imported may be unused now.)
    }
}

/// How many large DLLs are loaded, and their objects' MB (for the thread
/// report).
pub fn large_dlls() -> (usize, u64) {
    let r = REGISTRY.lock();
    let l = r.modules.iter().filter(|m| is_large_dll(m));
    l.fold((0, 0), |(n, mb), m| (n + 1, mb + (m.objects.iter().map(|o| o.size as u64).sum::<u64>() >> 20)))
}

/// Whether a live process uses `m`: its program, a DLL it loaded, or
/// what they import.
fn in_use(m: &Arc<Module>) -> bool {
    fn uses(x: &Arc<Module>, m: &Arc<Module>, seen: &mut Vec<u16>) -> bool {
        if Arc::ptr_eq(x, m) {
            return true;
        }
        if seen.contains(&x.hmte) {
            return false;
        }
        seen.push(x.hmte);
        x.deps().iter().any(|i| uses(i, m, seen))
    }
    crate::task::process::all().iter().any(|p| {
        let mut seen = Vec::new();
        uses(&p.exe(), m, &mut seen) || p.loaded.lock().iter().any(|(x, _)| uses(x, m, &mut seen))
    })
}

/// A DLL's writable shared data back to how it was loaded, its global
/// initialisation not done.
fn reset(m: &Module) {
    for o in &m.objects {
        let (Some(sh), Some(img)) = (&o.shared, &o.pristine) else { continue };
        for (i, page) in img.chunks(crate::vm::PAGE as usize).enumerate() {
            if let Some(fr) = sh.frame(i) {
                unsafe { core::ptr::copy_nonoverlapping(page.as_ptr(), crate::mm::phys::phys_to_virt(fr), page.len()) };
            }
        }
    }
    m.global_init_done.store(false, core::sync::atomic::Ordering::Relaxed);
}

/// Load (or find) a DLL and attach it to the address space `space`
/// locks. Loading reads files, which may wait for the disk, so the
/// address space (a spin lock) is only locked for the attaching.
pub fn load_dll<G: core::ops::DerefMut<Target = AddressSpace>>(name: &str, space: impl FnOnce() -> G) -> Result<Arc<Module>, u32> {
    let _l = lock();
    let m = load_global(name)?;
    attach(&m, &mut space())?;
    Ok(m)
}

/// `load_dll` for a process that uses the modules `used`. Instance data
/// still mapped for a DLL (or an import of it) the process let go of starts
/// over: the C runtime of a DLL freed its heap at termination and keeps the
/// pointers in that data (RXULS.DLL, loaded by REXX for each RxFuncAdd).
pub fn load_dll_again<G: core::ops::DerefMut<Target = AddressSpace>>(name: &str, used: &[u16], space: impl FnOnce() -> G) -> Result<Arc<Module>, u32> {
    let _l = lock();
    let m = load_global(name)?;
    let mut sp = space();
    refresh_instance(&m, used, &mut Vec::new(), &mut sp);
    attach(&m, &mut sp)?;
    Ok(m)
}

/// Attach a DLL found by load_global64 for DosLoadModule from 64-bit code:
/// as load_dll_again, a DLL this process let go of gets fresh data.
pub fn attach_again(m: &Arc<Module>, used: &[u16], space: &mut AddressSpace) -> Result<(), u32> {
    refresh_instance(m, used, &mut Vec::new(), space);
    attach(m, space)
}

fn refresh_instance(m: &Arc<Module>, used: &[u16], seen: &mut Vec<u16>, space: &mut AddressSpace) {
    if used.contains(&m.hmte) || seen.contains(&m.hmte) {
        return;
    }
    seen.push(m.hmte);
    for o in m.objects.iter().filter(|o| o.shared.is_none()) {
        if !m.is_dll || !space.is_dll_object(o.base) {
            continue;
        }
        if space.restart(o.base) {
            continue;
        }
        // (The object's contents, then zeros: not a copy of all of it.)
        let p = o.pristine.as_ref().map_or(&[][..], |p| &p[..]);
        let n = p.len().min(o.size as usize);
        space.poke_bytes(o.base, &p[..n]);
        let zeros = [0u8; 1024];
        for at in (n..o.size as usize).step_by(zeros.len()) {
            space.poke_bytes(o.base + at as u32, &zeros[..zeros.len().min(o.size as usize - at)]);
        }
    }
    for d in &m.deps() {
        refresh_instance(d, used, seen, space);
    }
}

/// Map a module's objects into an address space (if not already) and attach
/// its imports.
pub fn attach(m: &Arc<Module>, space: &mut AddressSpace) -> Result<(), u32> {
    if m.format == Format::Virtual {
        return Ok(());
    }
    if m.is_dll {
        if let Some(o) = m.objects.first() {
            if space.is_dll_object(o.base) {
                return Ok(());
            }
            if space.region(o.base).is_some() {
                crate::println!("loader: {}: this process has memory of its own at {:#x}, where the DLL is", m.name, o.base);
                return Err(err::NOT_ENOUGH_MEMORY);
            }
        }
    }
    if m.is_dll {
        for o in &m.objects {
            if let Some(sh) = &o.shared {
                space.map_shared(sh.clone(), o.prot, o.seg);
                if let Some(l) = o.limit {
                    space.set_seg_limit(o.base, l);
                }
            } else {
                space
                    .alloc_instance(o.base, o.size, o.prot | crate::vm::pag::COMMIT, o.seg)
                    .map_err(|_| err::NOT_ENOUGH_MEMORY)?;
                if let Some(l) = o.limit {
                    space.set_seg_limit(o.base, l);
                }
                if let Some(img) = &o.pristine {
                    space.set_contents(o.base, img);
                }
            }
        }
    }
    for imp in &m.deps() {
        attach(imp, space)?;
    }
    Ok(())
}

/// The environment of the program being loaded (set with the loader's lock
/// held, by load_exe_with).
static EXEC_ENV: SpinLock<Option<Vec<String>>> = SpinLock::new(None);

/// While a program is loaded: the value `name` has in the environment it
/// will have.
fn exec_env_var(name: &str) -> Option<Option<String>> {
    let e = EXEC_ENV.lock();
    let e = e.as_ref()?;
    Some(e.iter().filter_map(|v| v.split_once('=')).find(|v| v.0.eq_ignore_ascii_case(name)).map(|v| String::from(v.1)))
}

/// load_exe for a program that gets the environment `env`.
pub fn load_exe_with(env: &[String], path: &str, data: Arc<[u8]>, space: &mut AddressSpace) -> Result<Arc<Module>, u32> {
    let _l = lock();
    *EXEC_ENV.lock() = Some(env.to_vec());
    let r = load_exe(path, data, space);
    *EXEC_ENV.lock() = None;
    r
}

/// Load an executable into a fresh process address space.
pub fn load_exe(path: &str, data: Arc<[u8]>, space: &mut AddressSpace) -> Result<Arc<Module>, u32> {
    let m = {
        let _l = lock();
        let was = EXEC.swap(true, core::sync::atomic::Ordering::Relaxed);
        let m = load_image(path, data, false, false, Some(space));
        EXEC.store(was, core::sync::atomic::Ordering::Relaxed);
        m?
    };
    register(m.clone());
    attach(&m, space)?;
    Ok(m)
}

/// Parse and relocate a module. DLLs go to the shared arena (`space` is
/// None); an EXE is loaded straight into `space`.
fn load_image(path: &str, data: Arc<[u8]>, dll: bool, specific: bool, space: Option<&mut AddressSpace>) -> Result<Arc<Module>, u32> {
    if is_elf64(&data) {
        return elfload::load(path, data, dll, specific, space);
    }
    match os2_exe::detect(&data) {
        Ok(os2_exe::Format::Lx { header }) => lxload::load(path, data.clone(), header, dll, specific, space),
        Ok(os2_exe::Format::Ne { header }) => neload::load(path, data.clone(), header, dll, specific, space),
        // Windows' modules: rs2's Win32 layer (docs/WIN32.md, WIN64.md).
        Ok(os2_exe::Format::Pe { header }) if is_pe64(&data) => peload64::load(path, data.clone(), header, dll, specific, space),
        Ok(os2_exe::Format::Pe { header }) => peload::load(path, data.clone(), header, dll, specific, space),
        // As IBM's _ldrOpenNewExe: DOS and LE (DOS extenders) files are
        // not OS/2 modules.
        Ok(_) | Err(_) => Err(err::INVALID_EXE_SIGNATURE),
    }
}

enum ImportBy<'a> {
    Ordinal(u32),
    Name(&'a str),
}

fn import_target(imports: &[Arc<Module>], module: u16, by: ImportBy<'_>) -> Result<Target, u32> {
    let m = imports.get((module as usize).wrapping_sub(1)).ok_or(err::BAD_EXE_FORMAT)?;
    match by {
        ImportBy::Ordinal(o) => m.resolve_ordinal(o, 0),
        ImportBy::Name(n) => m.resolve_name(n, 0),
    }
}

/// DLLs being loaded: name, file path, loaded by its path, exports,
/// exported names. DLLs may import
/// each other (MMPM/2's MMPM, FILT and HHP; Resource Workshop's WORKLIB1
/// and WORKLIB2), as OS/2's loader allows: while a DLL loads, its exports
/// (its objects have their addresses already) are listed here, and a
/// module importing it meanwhile resolves those imports from here and gets
/// it in its [`Module::cyclic`] list once it is loaded. Loading the
/// import again instead would recurse until the kernel stack overflowed.
///
/// An import by name finds a DLL loading by name; an import by path (a
/// Windows DLL's imports are paths, neload: the program's directory first)
/// finds the DLL loading from that file, also one loaded by its path (a
/// Windows DLL that LoadLibrary found only by its path: W16CYC1 and
/// W16CYC2, each importing the other, recursed until the kernel stack
/// overflowed).
static PENDING: SpinLock<Vec<PendingDll>> = SpinLock::new(Vec::new());

struct PendingDll {
    name: String,
    path: String,
    specific: bool,
    exports: Vec<Export>,
    names: BTreeMap<String, u16>,
}

impl PendingDll {
    /// Is it what an import of `key` (a module name or a path) means?
    fn is(&self, key: &str) -> bool {
        if key.contains(['\\', '/', ':']) {
            self.path.eq_ignore_ascii_case(key)
        } else {
            !self.specific && self.name.eq_ignore_ascii_case(key)
        }
    }
}

/// Modules that imported a pending DLL: (importer, DLL).
static WAITING: SpinLock<Vec<(String, String)>> = SpinLock::new(Vec::new());

/// A DLL listed in PENDING while it loads (removed when dropped).
struct Pending(String);

impl Pending {
    fn add(name: &str, path: &str, specific: bool, exports: &[Export], names: &BTreeMap<String, u16>) -> Pending {
        let e = exports.iter().map(|e| match e {
            Export::At(t) => Export::At(*t),
            _ => Export::None,
        });
        PENDING.lock().push(PendingDll {
            name: name.to_string(),
            path: path.to_string(),
            specific,
            exports: e.collect(),
            names: names.clone(),
        });
        Pending(name.to_string())
    }

    fn has(name: &str) -> bool {
        PENDING.lock().iter().rev().any(|p| p.is(name))
    }

    fn target(name: &str, by: ImportBy<'_>) -> Result<Target, u32> {
        let l = PENDING.lock();
        let p = l.iter().rev().find(|p| p.is(name)).ok_or(err::MOD_NOT_FOUND)?;
        let ord = match by {
            ImportBy::Ordinal(o) => o,
            ImportBy::Name(n) => p.names.get(n).or_else(|| p.names.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v)).copied().ok_or(err::PROC_NOT_FOUND)? as u32,
        };
        match p.exports.get(ord.wrapping_sub(1) as usize) {
            Some(Export::At(t)) => Ok(*t),
            // A forwarder of a DLL still loading.
            _ => Err(err::INVALID_ORDINAL),
        }
    }

    /// A pending DLL `m` was loaded: it becomes a dependency of the
    /// modules that imported it meanwhile.
    fn loaded(m: &Arc<Module>) {
        let importers: Vec<String> = {
            let mut w = WAITING.lock();
            let v = w.iter().filter(|x| x.1.eq_ignore_ascii_case(&m.name)).map(|x| x.0.clone()).collect();
            w.retain(|x| !x.1.eq_ignore_ascii_case(&m.name));
            v
        };
        for i in importers {
            // (The Win32 DLLs have a 32- and a 64-bit build of one name.)
            let kin = |x: &&Arc<Module>| x.name.eq_ignore_ascii_case(&i) && x.format.is64() == m.format.is64();
            let found = REGISTRY.lock().modules.iter().find(kin).cloned();
            if let Some(x) = found {
                let mut c = x.cyclic.lock();
                if !c.iter().any(|y| Arc::ptr_eq(y, m)) {
                    c.push(m.clone());
                }
            }
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut l = PENDING.lock();
        if let Some(i) = l.iter().rposition(|p| p.name == self.0) {
            l.remove(i);
        }
    }
}

/// A module's imports: loaded modules, or the names of DLLs still loading.
struct Imports(Vec<Result<Arc<Module>, String>>);

impl Imports {
    /// Load the modules `own` imports (system-wide, not attached); those
    /// still loading (a circular reference) are resolved from PENDING.
    fn load(own: &str, names: &[String]) -> Result<Imports, u32> {
        Imports::load_with(own, names, load_global)
    }

    /// The same with `load` to load a module.
    fn load_with(own: &str, names: &[String], load: impl Fn(&str) -> Result<Arc<Module>, u32>) -> Result<Imports, u32> {
        let mut v = Vec::with_capacity(names.len());
        for n in names {
            let mname = module_name(n);
            // A path finds the DLL loading from that file, a name one
            // loading by name.
            let key = if n.contains(['\\', '/', ':']) { n.clone() } else { mname.clone() };
            if Pending::has(&key) {
                if crate::api::tracing() {
                    crate::trace!("    {own} imports {mname}, which is loading (circular reference)");
                }
                WAITING.lock().push((own.to_string(), mname.clone()));
                v.push(Err(key));
            } else {
                v.push(Ok(load(n)?));
            }
        }
        Ok(Imports(v))
    }

    fn target(&self, module: u16, by: ImportBy<'_>) -> Result<Target, u32> {
        match self.0.get((module as usize).wrapping_sub(1)) {
            Some(Ok(m)) => import_target(core::slice::from_ref(m), 1, by),
            Some(Err(name)) => Pending::target(name, by),
            None => Err(err::BAD_EXE_FORMAT),
        }
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|i| match i {
            Ok(m) => m.name.eq_ignore_ascii_case(name),
            Err(n) => module_name(n).eq_ignore_ascii_case(name),
        })
    }

    fn push(&mut self, m: Arc<Module>) {
        self.0.push(Ok(m));
    }

    /// The number (from 1, as in `target`) of the loaded module `name`.
    fn index(&self, name: &str) -> Option<u16> {
        self.0.iter().position(|i| matches!(i, Ok(m) if m.name.eq_ignore_ascii_case(name))).map(|i| i as u16 + 1)
    }

    /// The loaded ones, for [`Module::imports`].
    fn modules(self) -> Vec<Arc<Module>> {
        self.0.into_iter().flatten().collect()
    }
}

/// rs2's Win16 layer (docs/WIN16.md): the Windows modules WIN16.DLL
/// implements, with the base its ordinals for each start at (Windows
/// ordinal n of KERNEL is WIN16 ordinal 1000 + n).
pub const WIN16_DLL: &str = "WIN16";
pub const WIN16_MODULES: &[(&str, u32)] = &[
    ("KERNEL", 1000),
    ("USER", 2000),
    ("GDI", 3000),
    ("KEYBOARD", 4000),
    ("WIN87EM", 5000),
    ("SOUND", 5200),
    ("SYSTEM", 5400),
    ("COMMDLG", 6000),
    ("DDEML", 6100),
    ("TOOLHELP", 6200),
    ("VER", 6300),
    ("LZEXPAND", 6400),
    ("SHELL", 6500),
    ("COMPOBJ", 7000),
    ("OLE2", 7100),
    ("STORAGE", 7300),
    ("OLE2DISP", 7400),
    ("OLE2NLS", 7600),
    ("TYPELIB", 7700),
    ("STRESS", 7900),
    ("MMSYSTEM", 10000),
    ("WAVEMIX", 11300),
];

/// WIN16's entry for imports it does not have (a call ends the program).
pub const WIN16_UNDEFINED: u32 = 999;

/// KERNEL's absolute entries (WIN16 ordinals): __AHSHIFT, __AHINCR (a
/// huge block's tiles are 8 selectors apart) and __WINFLAGS (protected
/// mode, 386, enhanced mode, coprocessor, NT: WIN16's GetWinFlags).
pub const WIN16_CONSTANTS: &[(u32, u16)] = &[(1113, 3), (1114, 8), (1178, 0x4425)];

/// Where a Windows module's import of `name` goes: WIN16 and the
/// ordinal base for the system modules, else `name` itself (base 0).
pub fn win16_import(name: &str) -> (String, u32) {
    let m = module_name(name);
    match WIN16_MODULES.iter().find(|(n, _)| *n == m) {
        Some(&(_, base)) => (String::from(WIN16_DLL), base),
        None => (m, 0),
    }
}

/// rs2's Win32 layer (docs/WIN32.md): the Windows system DLLs and the
/// rs2 DLLs that implement them (exporting Windows' names).
pub const WIN32_MODULES: &[(&str, &str)] = &[
    ("KERNEL32", "W32KERN"),
    ("KERNELBASE", "W32KERN"),
    ("NTDLL", "W32NTDLL"),
    ("USER32", "W32USER"),
    ("GDI32", "W32USER"),
    ("MSIMG32", "W32USER"),
    // CTL3D32: Windows NT's copy in its system directory (ctl3d.rs).
    ("CTL3D32", "W32USER"),
    ("COMDLG32", "W32USER"),
    ("USP10", "W32USER"),
    ("MSCTF", "W32USER"),
    // The monitors' scaling.
    ("SHCORE", "W32USER"),
    // The C runtimes: Windows' own MSVCRT.DLL, Visual C++'s and the UCRT.
    ("MSVCRT", "W32CRT"),
    // Visual C++ 6's C++ library: the few calls programs import (cxx.rs).
    ("MSVCP60", "W32CRT"),
    ("MSVCR70", "W32CRT"),
    ("MSVCR71", "W32CRT"),
    ("MSVCR80", "W32CRT"),
    ("MSVCR90", "W32CRT"),
    ("MSVCR100", "W32CRT"),
    ("MSVCR110", "W32CRT"),
    ("MSVCR120", "W32CRT"),
    ("UCRTBASE", "W32CRT"),
    // Visual C++ 2015's and later: exceptions and the memory functions.
    ("VCRUNTIME140", "W32CRT"),
    ("VCRUNTIME140_1", "W32CRT"),
    ("ADVAPI32", "W32ADV"),
    ("OLE32", "W32OLE"),
    ("COMBASE", "W32OLE"),
    ("OLEAUT32", "W32OLE"),
    // OLEPRO32's functions (the font object...) are OLEAUT32's too.
    ("OLEPRO32", "W32OLE"),
    // URL monikers and downloads (files only: userland/w32ole/src/urlmon.rs).
    ("URLMON", "W32OLE"),
    ("RPCRT4", "W32OLE"),
    // SECUR32 and the half of it newer programs name (w32adv/src/sspi.rs).
    ("SECUR32", "W32ADV"),
    ("SSPICLI", "W32ADV"),
    ("AUTHZ", "W32ADV"),
    ("COMCTL32", "W32CCTL"),
    ("WSOCK32", "W32SOCK"),
    ("WS2_32", "W32SOCK"),
    // MSWSOCK's TransmitFile (the JDK's nio.dll) is W32SOCK's.
    ("MSWSOCK", "W32SOCK"),
    // The interfaces and the resolver (userland/w32sock/src/iphlp.rs).
    ("IPHLPAPI", "W32SOCK"),
    ("SHELL32", "W32SHELL"),
    // SHGetFolderPath's own DLL from before SHELL32 had it (.NET uses it).
    ("SHFOLDER", "W32SHELL"),
    ("USERENV", "W32SHELL"),
    // The rich edit control, 1.0 and 2.0 (userland/w32rich).
    ("RICHED32", "W32RICH"),
    ("RICHED20", "W32RICH"),
    ("MSFTEDIT", "W32RICH"),
    // HTML Help: shown by the help manager (userland/w32user/src/winhelp.rs).
    ("HHCTRL", "W32USER"),
    // MSXML: the XML DOM and XMLHTTP (userland/w32xml).
    ("MSXML", "W32XML"),
    ("MSXML2", "W32XML"),
    ("MSXML3", "W32XML"),
    ("MSXML6", "W32XML"),
    // The WebBrowser control (userland/w32ie): SHDOCVW before Internet
    // Explorer 7, IEFRAME after.
    ("SHDOCVW", "W32IE"),
    ("IEFRAME", "W32IE"),
    // Webcams: Video for Windows' capture window, and DirectShow's capture
    // graph (userland/w32cap).
    ("AVICAP32", "W32CAP"),
    ("QUARTZ", "W32CAP"),
    ("DEVENUM", "W32CAP"),
    ("QCAP", "W32CAP"),
    ("QEDIT", "W32CAP"),
    // SHLWAPI's path and string calls (userland/w32shlw).
    ("SHLWAPI", "W32SHLW"),
    // Hyperlink objects and browse contexts (userland/w32hlink).
    ("HLINK", "W32HLINK"),
    // The Windows Imaging Component (userland/w32wic).
    ("WINDOWSCODECS", "W32WIC"),
    // DirectWrite (userland/w32dwrt).
    ("DWRITE", "W32DWRT"),
    // GDI+ (userland/w32gdip).
    ("GDIPLUS", "W32GDIP"),
    ("WINDOWSCODECSEXT", "W32WIC"),
    // The ODBC driver manager and installer (userland/w32odbc, w32odbcp).
    ("ODBC32", "W32ODBC"),
    ("ODBCCP32", "W32ODBCP"),
    // Windows Installer (userland/w32msi).
    ("MSI", "W32MSI"),
    // CABINET's FDI (userland/w32cab).
    ("CABINET", "W32CAB"),
    // SETUPAPI's file queues; its INF and device calls are W32STUB's.
    ("SETUPAPI", "W32CAB"),
    ("VERSION", "W32KERN"),
    ("PSAPI", "W32KERN"),
    // Sound, MCI, multimedia timers (userland/w32mm).
    ("WINMM", "W32MM"),
    // LZ32's expansion of COMPRESS's files (userland/w32kern/src/lz.rs).
    ("LZ32", "W32KERN"),
    // The printers (userland/w32user/src/spool.rs).
    ("WINSPOOL", "W32USER"),
    // Certificates and signatures (userland/w32adv/src/crypt32.rs).
    ("CRYPT32", "W32ADV"),
    ("WINTRUST", "W32ADV"),
    // OpenGL (docs/GPU.md, "OPENGL32").
    ("OPENGL32", "W32GL"),
    ("GLU32", "W32GL"),
    // System DLLs rs2 has no DLL for yet: every import of them is one of
    // W32STUB's polite stubs (docs/WIN32.md, "Polite stubs"). The list is
    // tools/scripts/gen_w32_stubs.py's, less the DLLs above.
    ("BCRYPT", "W32ADV"),
    ("BCRYPTPRIMITIVES", "W32ADV"),
    ("NCRYPT", "W32STUB"),
    ("WINSCARD", "W32STUB"),
    ("DBGENG", "W32STUB"),
    ("DWMAPI", "W32USER"),
    ("PROPSYS", STUB_DLL),
    ("OLEDLG", STUB_DLL),
    ("WINHTTP", STUB_DLL),
    ("CLUSAPI", STUB_DLL),
    ("WTSAPI32", STUB_DLL),
    ("OLEACC", STUB_DLL),
    ("POWRPROF", STUB_DLL),
    ("WLDAP32", STUB_DLL),
    ("CRYPTUI", STUB_DLL),
    ("CREDUI", STUB_DLL),
    ("NTDSAPI", STUB_DLL),
    ("ACTIVEDS", STUB_DLL),
    ("NEWDEV", STUB_DLL),
    ("PDH", STUB_DLL),
    ("RESUTILS", STUB_DLL),
    ("HTTPAPI", STUB_DLL),
    ("LOADPERF", STUB_DLL),
    ("AVIFIL32", STUB_DLL),
    ("NDDEAPI", STUB_DLL),
    ("IMAGEHLP", STUB_DLL),
    ("MSACM32", STUB_DLL),
    ("MPR", STUB_DLL),
    ("IMM32", STUB_DLL),
    ("WININET", STUB_DLL),
    ("UXTHEME", STUB_DLL),
    ("NETAPI32", STUB_DLL),
    ("DBGHELP", STUB_DLL),
    ("MSVFW32", STUB_DLL),
    ("MAPI32", STUB_DLL),
    ("DDRAW", STUB_DLL),
    ("DSOUND", STUB_DLL),
    ("DINPUT", STUB_DLL),
    // (windows.data.pdf.dll is WINDOWS as a module name.)
    ("UIAUTOMATIONCORE", STUB_DLL),
    ("DXGI", STUB_DLL),
    ("D3D11", STUB_DLL),
    ("D2D1", STUB_DLL),
    ("PRNTVPT", STUB_DLL),
    ("WINDOWS", STUB_DLL),
    ("CFGMGR32", STUB_DLL),
    ("HID", STUB_DLL),
    ("WINUSB", STUB_DLL),
    ("MSCMS", STUB_DLL),
    ("DNSAPI", STUB_DLL),
    ("MF", STUB_DLL),
    ("MFPLAT", STUB_DLL),
    ("MFREADWRITE", STUB_DLL),
    ("NDFAPI", STUB_DLL),
    ("TBS", STUB_DLL),
    ("WEVTAPI", STUB_DLL),
    ("DHCPCSVC", STUB_DLL),
    ("BTHPROPS", STUB_DLL),
    ("ESENT", STUB_DLL),
    ("MMDEVAPI", "W32MM"),
];

/// W32STUB, the Win32 layer's polite stubs: "DLL.Function" for every
/// function of the system DLLs, which pops its arguments and fails.
pub const STUB_DLL: &str = "W32STUB";

/// System DLLs that programs install: the installed DLL is loaded when
/// there is one, else rs2's module named here. MAPI32.DLL comes with a
/// mail client; MSVCR100.DLL with Visual C++ 2010's programs, whose
/// MSVCP100 and MFC100 use its Concurrency runtime and share their heap
/// and files with it (W32CRT has only its C part).
pub fn prefer_installed(name: &str) -> Option<&'static str> {
    match module_name(name).as_str() {
        "MAPI32" => Some(STUB_DLL),
        "MSVCR100" => Some("W32CRT"),
        _ => None,
    }
}

/// The DLL an API set stands for, where that is one DLL (W32KERN's
/// base_name has the same).
fn api_set_host(m: String) -> String {
    const SETS: &[(&str, &str)] = &[
        ("API-MS-WIN-POWER-", "POWRPROF"),
        ("API-MS-WIN-SHCORE-", "SHCORE"),
        ("API-MS-WIN-DOWNLEVEL-SHELL32-", "SHELL32"),
        ("API-MS-WIN-DOWNLEVEL-SHLWAPI-", "SHLWAPI"),
        ("API-MS-WIN-DOWNLEVEL-ADVAPI32-", "ADVAPI32"),
        ("API-MS-WIN-DOWNLEVEL-OLE32-", "OLE32"),
        ("API-MS-WIN-CORE-WINRT-", "COMBASE"),
        ("API-MS-WIN-CORE-COM-", "COMBASE"),
    ];
    SETS.iter().find(|(s, _)| m.starts_with(s)).map_or(m, |(_, d)| String::from(*d))
}

/// Whether `name` is a Windows system DLL (one rs2's Win32 layer stands
/// in for), whose missing functions are W32STUB's stubs.
pub fn win32_system(name: &str) -> bool {
    let m = api_set_host(module_name(name));
    m.starts_with("API-MS-WIN-CRT-") || m.starts_with("API-MS-WIN-CORE-") || WIN32_MODULES.iter().any(|(n, _)| *n == m)
}

/// The module an import of `name` by a Win32 module loads: an rs2 Win32
/// DLL for the system DLLs (the UCRT's API sets, `api-ms-win-crt-*`, are
/// W32CRT, KERNEL32's, `api-ms-win-core-*`, W32KERN), else the module
/// name.
pub fn win32_import(name: &str) -> String {
    let m = api_set_host(module_name(name));
    if m.starts_with("API-MS-WIN-CRT-") {
        return String::from("W32CRT");
    }
    if m.starts_with("API-MS-WIN-CORE-") {
        return String::from("W32KERN");
    }
    match WIN32_MODULES.iter().find(|(n, _)| *n == m) {
        Some(&(_, rs2)) => String::from(rs2),
        None => m,
    }
}

/// Write a fixup value of `size` bytes at `at` in an image buffer.
fn patch(buf: &mut [u8], at: isize, bytes: &[u8]) {
    for (i, &b) in bytes.iter().enumerate() {
        let p = at + i as isize;
        if p >= 0 && (p as usize) < buf.len() {
            buf[p as usize] = b;
        }
    }
}

fn app_type_from_flags(pm_bits: u32) -> u32 {
    // FAPPTYP_NOTWINDOWCOMPAT 1, WINDOWCOMPAT 2, WINDOWAPI 3.
    pm_bits & 3
}
