//! Loadable kernel modules (`.KMD`, docs/MODULES.md).
//!
//! A module is an x86-64 ELF shared object built against `crates/rs2-ddk`:
//! position independent, its only imports the kernel's DDK exports
//! (`ddk::lookup`), its one export `rs2_module` (an `rs2_ddk::ModuleInfo`).
//!
//! Loading: the image gets fresh zeroed frames, the `PT_LOAD` segments are
//! copied in and the relocations applied, all through the kernel's mapping
//! of physical memory; only then are the pages mapped at the module's
//! address in [`BASE`]'s region, each with its final permissions (text
//! read-only and executable, everything else no-execute, written only
//! where a writable segment lies and not in the RELRO part, which is
//! final once relocated). Pages are never remapped, so no other CPU can
//! hold a stale translation. Then the module's `init` runs.
//!
//! Modules come from two places: the boot loader's (`\RS2\MODULES` on the
//! EFI system partition, [`load_boot_modules`], before any driver) and
//! CONFIG.SYS's `BASEDEV=` and `DEVICE=` lines naming a `.KMD` file
//! ([`load_config_modules`], once C: is there).
//!
//! Unloading ([`unload`], for modules with an `exit` entry, DDK 1.2):
//! every call the kernel makes into a module (its NIC, sound and disk
//! tables, its interrupt handlers) goes through the module's [`Gate`].
//! Unloading closes the gate and waits for calls under way, has the
//! module stop its hardware and threads (`exit`), takes away its
//! interrupt handlers, lets it free what is left (`cleanup`), and unmaps
//! the image. Its address range is not reused.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use rs2_ddk::{ModuleInfo, PciMatch};

use crate::mm::paging::{self, NO_EXEC, WRITABLE};
use crate::mm::phys;
use crate::sync::SpinLock;

/// The modules' region: PML4 slot 448, 512 GB.
pub const BASE: u64 = 0xffff_e000_0000_0000;
const END: u64 = BASE + (1 << 39);
const PAGE: u64 = 4096;
/// Largest module accepted.
const MAX_IMAGE: u64 = 64 << 20;

/// Where the next module goes (each followed by an unmapped guard page).
static NEXT: SpinLock<u64> = SpinLock::new(BASE);

/// The way into a module: the kernel's calls into it pass while it is
/// open, counted, and unloading waits for them.
pub struct Gate {
    pub id: u32,
    /// Calls into the module's tables (NIC, sound, disk).
    open: AtomicBool,
    /// Calls of its interrupt handlers (closed after `exit`).
    irq_open: AtomicBool,
    /// Its `init` runs, or an unload: only one of them at a time, or its
    /// code would go while it runs.
    changing: AtomicBool,
    inflight: AtomicUsize,
    /// Its kernel threads still running, and their handles.
    threads: AtomicUsize,
    pub thread_handles: SpinLock<Vec<Arc<crate::task::thread::Thread>>>,
    /// INTx handlers to remove from their lines: (handler, context).
    pub intx: SpinLock<Vec<(fn(usize), usize)>>,
    /// Its message vectors and the contexts of their handlers.
    pub vectors: SpinLock<Vec<(u8, usize)>>,
    /// Its disks (the kernel's handles on them).
    pub disks: SpinLock<Vec<Arc<dyn crate::fs::block::BlockDev>>>,
}

/// A module's `init` or an unload under way (see [`Gate::change`]).
struct Change<'a>(&'a Gate);

impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.0.changing.store(false, Ordering::SeqCst);
    }
}

/// A call into a module under way (see [`Gate::enter`]).
pub struct Pass<'a>(&'a Gate);

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        self.0.inflight.fetch_sub(1, Ordering::SeqCst);
    }
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

impl Gate {
    pub(crate) fn new() -> Arc<Gate> {
        Arc::new(Gate {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            open: AtomicBool::new(true),
            irq_open: AtomicBool::new(true),
            changing: AtomicBool::new(false),
            inflight: AtomicUsize::new(0),
            threads: AtomicUsize::new(0),
            thread_handles: SpinLock::new(Vec::new()),
            intx: SpinLock::new(Vec::new()),
            vectors: SpinLock::new(Vec::new()),
            disks: SpinLock::new(Vec::new()),
        })
    }

    /// Be the only one to start or unload the module; None while another is.
    fn change(&self) -> Option<Change<'_>> {
        // (`then`, not `then_some`: one made in vain would end the other's.)
        (!self.changing.swap(true, Ordering::SeqCst)).then(|| Change(self))
    }

    fn pass(&self, open: &AtomicBool) -> Option<Pass<'_>> {
        self.inflight.fetch_add(1, Ordering::SeqCst);
        if open.load(Ordering::SeqCst) {
            Some(Pass(self))
        } else {
            self.inflight.fetch_sub(1, Ordering::SeqCst);
            None
        }
    }

    /// Enter the module (a table call); None once it is being unloaded.
    pub fn enter(&self) -> Option<Pass<'_>> {
        self.pass(&self.open)
    }

    /// Whether it is not being unloaded.
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    /// Let no more calls in (a driver process that is ending).
    pub(crate) fn close(&self) {
        self.open.store(false, Ordering::SeqCst);
        self.irq_open.store(false, Ordering::SeqCst);
    }

    /// Wait until the calls under way are done.
    pub(crate) fn drain(&self) -> bool {
        Gate::wait(UNLOAD_WAIT_MS, || self.inflight.load(Ordering::SeqCst) == 0)
    }

    /// Enter its interrupt handler.
    pub fn enter_irq(&self) -> Option<Pass<'_>> {
        self.pass(&self.irq_open)
    }

    /// A module thread starts or ends.
    pub fn thread_started(&self) {
        self.threads.fetch_add(1, Ordering::SeqCst);
    }
    pub fn thread_ended(&self) {
        self.threads.fetch_sub(1, Ordering::SeqCst);
    }

    /// Wait (up to `ms`) until `done`.
    fn wait(ms: u64, mut done: impl FnMut() -> bool) -> bool {
        let end = crate::irq::uptime_ms() + ms;
        while !done() {
            if crate::irq::uptime_ms() >= end {
                return false;
            }
            crate::task::sched::sleep_ms(2);
        }
        true
    }
}

/// The gate of the module holding `addr` (a function a module hands the
/// kernel: that is how the DDK tells which module is calling).
pub fn gate_of(addr: usize) -> Option<Arc<Gate>> {
    let a = addr as u64;
    if !(BASE..END).contains(&a) {
        return None;
    }
    LOADED.lock().iter().find(|m| (m.base..m.base + m.size).contains(&a)).map(|m| m.gate.clone())
}

/// A loaded module.
pub struct Loaded {
    /// The file's name ("PCNET.KMD").
    pub file: String,
    /// The name the module gives itself.
    pub name: String,
    pub base: u64,
    pub size: u64,
    #[allow(dead_code)] // for later DDK versions' entries
    pub info: &'static ModuleInfo,
    /// The PCI functions it drives (checked to lie in the image).
    pub pci_ids: &'static [PciMatch],
    /// Its `init` failed: kept for backtraces (threads or handlers it
    /// set up may still run), offered no devices.
    pub failed: bool,
    /// It uses a class only modules in the kernel can serve ([`KERNEL_ONLY`]).
    pub kernel_only: bool,
    pub gate: Arc<Gate>,
    /// Its signature was checked and good.
    pub signed: bool,
    /// Its frames, freed when it is unloaded.
    frames: Vec<u64>,
    exit: Option<unsafe extern "C" fn()>,
    cleanup: Option<unsafe extern "C" fn()>,
}

/// Exports a driver process does not have.
const KERNEL_ONLY: [&str; 2] = ["ddk_block_register", "ddk_gpu_register"];

/// A module's PCI driver, as the registry offers functions to it.
pub struct PciModule {
    pub file: String,
    pub ids: Cow<'static, [PciMatch]>,
    pub probe: Probe,
}

/// How a module's `probe` is called.
pub enum Probe {
    Kernel(unsafe extern "C" fn(*const rs2_ddk::PciDevice) -> i32),
    /// It runs in a process of its own.
    Process(Arc<crate::drvproc::Driver>),
}

impl PciModule {
    /// Offer it the function `d`: whether it took it.
    pub fn probe(&self, d: &crate::drivers::pci::Device, pd: &rs2_ddk::PciDevice) -> bool {
        match &self.probe {
            Probe::Kernel(f) => unsafe { f(pd) == rs2_ddk::PROBE_TAKEN },
            Probe::Process(p) => p.probe(d, pd),
        }
    }
}

/// The loaded modules that drive PCI functions, in load order.
pub fn pci_drivers() -> Vec<PciModule> {
    LOADED
        .lock()
        .iter()
        .filter(|m| !m.pci_ids.is_empty() && !m.failed)
        .filter_map(|m| Some(PciModule { file: m.file.clone(), ids: Cow::Borrowed(m.pci_ids), probe: Probe::Kernel(m.info.probe?) }))
        .collect()
}

/// The modules loaded and initialised.
pub static LOADED: SpinLock<Vec<Loaded>> = SpinLock::new(Vec::new());

const ET_DYN: u16 = 3;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_GNU_RELRO: u32 = 0x6474_e552;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

const DT_NULL: u64 = 0;
const DT_PLTRELSZ: u64 = 2;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_STRSZ: u64 = 10;
const DT_TEXTREL: u64 = 22;
const DT_JMPREL: u64 = 23;

const R_X86_64_NONE: u32 = 0;
const R_X86_64_64: u32 = 1;
const R_X86_64_GLOB_DAT: u32 = 6;
const R_X86_64_JUMP_SLOT: u32 = 7;
const R_X86_64_RELATIVE: u32 = 8;

fn u16le(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32le(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64le(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

struct Seg {
    vaddr: u64,
    offset: u64,
    filesz: u64,
    memsz: u64,
    flags: u32,
}

/// The file and its segments, for reading the dynamic tables.
struct File<'a> {
    data: &'a [u8],
    segs: Vec<Seg>,
}

impl File<'_> {
    /// The file offset of `vaddr` (in a segment's file part).
    fn offset(&self, vaddr: u64) -> Option<usize> {
        let s = self.segs.iter().find(|s| vaddr >= s.vaddr && vaddr < s.vaddr + s.filesz)?;
        usize::try_from(s.offset + (vaddr - s.vaddr)).ok()
    }

    fn u32_at(&self, vaddr: u64) -> Option<u32> {
        u32le(self.data, self.offset(vaddr)?)
    }
}

/// The dynamic symbol table.
struct Syms<'a> {
    file: &'a File<'a>,
    symtab: u64,
    strtab: u64,
    strsz: u64,
    count: u32,
}

struct Sym<'a> {
    name: &'a str,
    value: u64,
    shndx: u16,
}

impl<'a> Syms<'a> {
    fn get(&self, i: u32) -> Option<Sym<'a>> {
        if i >= self.count {
            return None;
        }
        let o = self.file.offset(self.symtab + i as u64 * 24)?;
        let d = self.file.data;
        let name_off = u32le(d, o)? as u64;
        let shndx = u16le(d, o + 6)?;
        let value = u64le(d, o + 8)?;
        if name_off >= self.strsz {
            return None;
        }
        let s = self.file.offset(self.strtab + name_off)?;
        let len = d[s..].iter().position(|&b| b == 0)?;
        Some(Sym { name: core::str::from_utf8(&d[s..s + len]).ok()?, value, shndx })
    }

    fn find(&self, name: &str) -> Option<Sym<'a>> {
        (1..self.count).filter_map(|i| self.get(i)).find(|s| s.name == name && s.shndx != 0)
    }
}

/// The image being built: one frame per page, written through the
/// physical map.
struct Image {
    frames: Vec<u64>,
    /// Page permissions: writable, executable.
    write: Vec<bool>,
    exec: Vec<bool>,
}

impl Image {
    fn new(pages: usize) -> Option<Image> {
        let mut frames = Vec::with_capacity(pages);
        for _ in 0..pages {
            match phys::alloc() {
                Some(f) => frames.push(f),
                None => {
                    for f in frames {
                        phys::free(f);
                    }
                    return None;
                }
            }
        }
        Some(Image { frames, write: alloc::vec![false; pages], exec: alloc::vec![false; pages] })
    }

    fn size(&self) -> u64 {
        self.frames.len() as u64 * PAGE
    }

    fn write(&mut self, off: u64, data: &[u8]) -> bool {
        if off.checked_add(data.len() as u64).is_none_or(|e| e > self.size()) {
            return false;
        }
        let mut done = 0usize;
        while done < data.len() {
            let at = off + done as u64;
            let in_page = (PAGE - at % PAGE) as usize;
            let n = in_page.min(data.len() - done);
            let p = phys::phys_to_virt(self.frames[(at / PAGE) as usize] + at % PAGE);
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), p, n) };
            done += n;
        }
        true
    }

    fn write_u64(&mut self, off: u64, v: u64) -> bool {
        self.write(off, &v.to_le_bytes())
    }

    fn free(self) {
        for f in self.frames {
            phys::free(f);
        }
    }
}

/// A module's image, relocated and ready to be mapped: in the kernel
/// ([`load`]) or in a driver process (drvproc.rs).
pub(crate) struct Built {
    /// One frame per page. The caller's now.
    pub frames: Vec<u64>,
    /// Page permissions: writable, executable (never both, checked).
    pub write: Vec<bool>,
    pub exec: Vec<bool>,
    pub base: u64,
    pub size: u64,
    /// `rs2_module`'s offset in the image, and the size it gives itself.
    pub desc: u64,
    pub dsize: u32,
    /// The DDK version it was built for.
    pub version: (u16, u16),
    pub signed: bool,
}

/// Check the module file `data` and build its image. `place` says where an
/// image of so many bytes goes, `lookup` where its imports are.
pub(crate) fn build(
    file: &str,
    data: &[u8],
    place: impl FnOnce(u64) -> Result<u64, &'static str>,
    lookup: impl Fn(&str) -> Option<u64>,
) -> Result<Built, String> {
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
    let (data, signed) = check_signature(file, data)?;
    if data.len() < 64 || &data[..4] != b"\x7fELF" || data[4] != 2 || data[5] != 1 {
        return fail("not an ELF64 file");
    }
    if u16le(data, 16) != Some(ET_DYN) || u16le(data, 18) != Some(62) {
        return fail("not an x86-64 shared object");
    }
    let phoff = u64le(data, 32).unwrap_or(0) as usize;
    let phentsize = u16le(data, 54).unwrap_or(0) as usize;
    let phnum = u16le(data, 56).unwrap_or(0) as usize;
    if phentsize < 56 {
        return fail("bad program headers");
    }
    let mut segs = Vec::new();
    let mut dynamic = None;
    let mut relro = (0, 0);
    for i in 0..phnum {
        let o = phoff + i * phentsize;
        let (Some(ty), Some(flags), Some(offset), Some(vaddr), Some(filesz), Some(memsz)) =
            (u32le(data, o), u32le(data, o + 4), u64le(data, o + 8), u64le(data, o + 16), u64le(data, o + 32), u64le(data, o + 40))
        else {
            return fail("truncated program headers");
        };
        match ty {
            PT_LOAD => {
                if filesz > memsz || offset.checked_add(filesz).is_none_or(|e| e > data.len() as u64) {
                    return fail("segment outside the file");
                }
                segs.push(Seg { vaddr, offset, filesz, memsz, flags });
            }
            PT_DYNAMIC => dynamic = Some(vaddr),
            PT_GNU_RELRO => relro = (vaddr, vaddr.saturating_add(memsz)),
            _ => {}
        }
    }
    let Some(top) = segs.iter().map(|s| s.vaddr.saturating_add(s.memsz)).max() else {
        return fail("no loadable segments");
    };
    if top > MAX_IMAGE {
        return fail("image too large");
    }
    let Some(dynamic) = dynamic else {
        return fail("no dynamic section");
    };
    let f = File { data, segs };

    // The dynamic section.
    let (mut rela, mut relasz, mut jmprel, mut pltrelsz) = (0, 0, 0, 0);
    let (mut symtab, mut strtab, mut strsz, mut hash) = (0, 0, 0, 0);
    let mut i = 0;
    loop {
        let (Some(tag), Some(val)) = (f.offset(dynamic + i * 16).and_then(|o| u64le(data, o)), f.offset(dynamic + i * 16 + 8).and_then(|o| u64le(data, o)))
        else {
            return fail("truncated dynamic section");
        };
        match tag {
            DT_NULL => break,
            DT_RELA => rela = val,
            DT_RELASZ => relasz = val,
            DT_JMPREL => jmprel = val,
            DT_PLTRELSZ => pltrelsz = val,
            DT_SYMTAB => symtab = val,
            DT_STRTAB => strtab = val,
            DT_STRSZ => strsz = val,
            DT_HASH => hash = val,
            DT_TEXTREL => return fail("relocations in text (not built position independent)"),
            _ => {}
        }
        i += 1;
    }
    // DT_HASH's second word is the number of symbols.
    let Some(count) = (hash != 0).then(|| f.u32_at(hash + 4)).flatten() else {
        return fail("no DT_HASH (link with --hash-style=sysv or both)");
    };
    let syms = Syms { file: &f, symtab, strtab, strsz, count };

    // The image and where it goes.
    let pages = top.div_ceil(PAGE) as usize;
    let size = pages as u64 * PAGE;
    let base = match place(size) {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    let Some(mut img) = Image::new(pages) else {
        return fail("out of memory");
    };
    for s in &f.segs {
        let file_part = &data[s.offset as usize..(s.offset + s.filesz) as usize];
        if !img.write(s.vaddr, file_part) {
            img.free();
            return fail("segment outside the image");
        }
        let (start, end) = (s.vaddr, s.vaddr + s.memsz);
        let pages_of = |a: u64, b: u64| ((a / PAGE) as usize).min(pages)..(b.div_ceil(PAGE) as usize).min(pages);
        for x in &mut img.exec[pages_of(start, end)] {
            *x |= s.flags & PF_X != 0;
        }
        // Writable where the segment lies outside RELRO (the GOT and
        // `.data.rel.ro`, written only by the relocations below).
        if s.flags & PF_W != 0 {
            for (a, b) in [(start, end.min(relro.0)), (start.max(relro.1), end)] {
                if a < b {
                    img.write[pages_of(a, b)].fill(true);
                }
            }
        }
    }

    // Relocations.
    let mut unresolved: Vec<&str> = Vec::new();
    for (table, len) in [(rela, relasz), (jmprel, pltrelsz)] {
        if table == 0 {
            continue;
        }
        for r in 0..len / 24 {
            let at = table + r * 24;
            let (Some(off), Some(info), Some(addend)) =
                (f.offset(at).and_then(|o| u64le(data, o)), f.offset(at + 8).and_then(|o| u64le(data, o)), f.offset(at + 16).and_then(|o| u64le(data, o)))
            else {
                img.free();
                return fail("truncated relocations");
            };
            let (ty, sym) = (info as u32, (info >> 32) as u32);
            let value = match ty {
                R_X86_64_NONE => continue,
                R_X86_64_RELATIVE => base.wrapping_add(addend),
                R_X86_64_64 | R_X86_64_GLOB_DAT | R_X86_64_JUMP_SLOT => {
                    let Some(s) = syms.get(sym) else {
                        img.free();
                        return fail("relocation with a bad symbol");
                    };
                    let target = if s.shndx != 0 {
                        base.wrapping_add(s.value)
                    } else if let Some(a) = lookup(s.name) {
                        a
                    } else {
                        if !unresolved.contains(&s.name) {
                            unresolved.push(s.name);
                        }
                        continue;
                    };
                    if ty == R_X86_64_64 { target.wrapping_add(addend) } else { target }
                }
                _ => {
                    img.free();
                    return fail(&alloc::format!("relocation type {ty} not supported"));
                }
            };
            if !img.write_u64(off, value) {
                img.free();
                return fail("relocation outside the image");
            }
        }
    }
    if !unresolved.is_empty() {
        img.free();
        return fail(&alloc::format!("needs {} (not in DDK {}.{})", unresolved.join(", "), rs2_ddk::DDK_MAJOR, rs2_ddk::DDK_MINOR));
    }

    // The module's descriptor, checked in the image before anything runs.
    let Some(desc) = syms.find("rs2_module") else {
        img.free();
        return fail("no rs2_module (not built with rs2_ddk::module!)");
    };
    if desc.value.checked_add(rs2_ddk::MODULE_INFO_SIZE_1_0 as u64).is_none_or(|e| e > size) {
        img.free();
        return fail("rs2_module outside the image");
    }
    let mut raw = [0u8; 16];
    for (k, b) in raw.iter_mut().enumerate() {
        let at = desc.value + k as u64;
        *b = unsafe { *phys::phys_to_virt(img.frames[(at / PAGE) as usize] + at % PAGE) };
    }
    let (magic, major, minor, dsize) = (u32le(&raw, 0).unwrap(), u16le(&raw, 4).unwrap(), u16le(&raw, 6).unwrap(), u32le(&raw, 8).unwrap());
    if magic != rs2_ddk::MODULE_MAGIC || dsize < rs2_ddk::MODULE_INFO_SIZE_1_0 {
        img.free();
        return fail("rs2_module is not a module descriptor");
    }
    if !rs2_ddk::compatible((rs2_ddk::DDK_MAJOR, rs2_ddk::DDK_MINOR), (major, minor)) {
        img.free();
        return fail(&alloc::format!("built for DDK {major}.{minor}, this kernel offers {}.{}", rs2_ddk::DDK_MAJOR, rs2_ddk::DDK_MINOR));
    }

    if (0..pages).any(|p| img.write[p] && img.exec[p]) {
        img.free();
        return fail("a page both writable and executable");
    }
    let Image { frames, write, exec } = img;
    Ok(Built { frames, write, exec, base, size, desc: desc.value, dsize, version: (major, minor), signed })
}

/// Load a module from `data` (the file `file`) and run its `init` with
/// `args`. Returns the module's name.
pub fn load(file: &str, data: &[u8], args: &str) -> Result<String, String> {
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
    let place = |size: u64| {
        let mut next = NEXT.lock();
        if *next + size + PAGE > END {
            return Err("module region full");
        }
        let b = *next;
        *next += size + PAGE;
        Ok(b)
    };
    let kernel_only = core::cell::Cell::new(false);
    let mut img = build(file, data, place, |name| {
        kernel_only.set(kernel_only.get() || KERNEL_ONLY.contains(&name));
        crate::ddk::lookup(name).map(|a| a as u64)
    })?;
    let (base, size, desc, dsize, (major, minor), signed) = (img.base, img.size, img.desc, img.dsize, img.version, img.signed);

    // Map it.
    let root = paging::kernel_root();
    for (p, &frame) in img.frames.iter().enumerate() {
        // Not global: unloading unmaps it, and the other processors drop
        // non-global translations when told to (smp::tlb_shootdown).
        let mut flags = 0;
        if img.write[p] {
            flags |= WRITABLE;
        }
        if !img.exec[p] {
            flags |= NO_EXEC;
        }
        if !paging::map(root, base + p as u64 * PAGE, frame, flags) {
            // Out of page-table memory: the pages mapped so far stay (the
            // region is not reused), the frames leak.
            return fail("out of memory for page tables");
        }
    }
    let info: &'static ModuleInfo = unsafe { &*((base + desc) as *const ModuleInfo) };
    // exit and cleanup from DDK 1.2 (a larger descriptor), in the image.
    let (exit, cleanup) = if dsize as usize >= core::mem::size_of::<ModuleInfo>() && desc + core::mem::size_of::<ModuleInfo>() as u64 <= size {
        (info.exit, info.cleanup)
    } else {
        (None, None)
    };
    let in_image = |p: u64, len: usize| p >= base && p.checked_add(len as u64).is_some_and(|e| e <= base + size);
    let name = if in_image(info.name as u64, info.name_len) {
        core::str::from_utf8(unsafe { core::slice::from_raw_parts(info.name, info.name_len) }).map_or_else(|_| String::from(file), String::from)
    } else {
        String::from(file)
    };
    let pci_ids: &'static [PciMatch] = if info.pci_count == 0 {
        &[]
    } else if info.probe.is_some()
        && (info.pci_ids as usize).is_multiple_of(core::mem::align_of::<PciMatch>())
        && info.pci_count.checked_mul(core::mem::size_of::<PciMatch>()).is_some_and(|n| in_image(info.pci_ids as u64, n))
    {
        unsafe { core::slice::from_raw_parts(info.pci_ids, info.pci_count) }
    } else {
        return fail("bad PCI match table");
    };
    crate::println!(
        "kmod: {file}: {name}, DDK {major}.{minor}, {}, at {base:#x}, {} KB, {} PCI matches",
        sig_label(signed),
        size / 1024,
        pci_ids.len()
    );

    // Listed before init runs, so a backtrace through init names it.
    let gate = Gate::new();
    let starter = gate.clone();
    let _starting = starter.change();
    let frames = core::mem::take(&mut img.frames);
    LOADED.lock().push(Loaded { file: String::from(file), name: name.clone(), base, size, info, pci_ids, failed: false, kernel_only: kernel_only.get(), gate, signed, frames, exit, cleanup });
    if let Some(init) = info.init {
        let r = unsafe { init(args.as_ptr(), args.len()) };
        if r != 0 {
            // Its memory stays: init may have left threads or handlers.
            if let Some(m) = LOADED.lock().iter_mut().find(|m| m.base == base) {
                m.failed = true;
            }
            return fail(&alloc::format!("initialisation failed ({r})"));
        }
    }
    Ok(name)
}

/// Load the modules the boot loader brought (`.KMD` files in
/// `\RS2\MODULES`), unless the command line says `rs2nomod`.
pub fn load_boot_modules() {
    let info = crate::boot_info();
    if skipped(None) {
        crate::println!("kmod: rs2nomod: modules not loaded");
        return;
    }
    let key = module_key().map_or_else(|| String::from("none"), |k| k[..4].iter().map(|b| alloc::format!("{b:02x}")).collect());
    let policy = match policy() {
        SigPolicy::Off => "off",
        SigPolicy::Warn => "warn",
        SigPolicy::Require => "require",
    };
    crate::println!("kmod: signatures: {policy} (key {key})");
    for m in info.modules() {
        let file = m.name();
        if !file.to_ascii_uppercase().ends_with(".KMD") {
            continue;
        }
        if skipped(Some(file)) {
            crate::println!("kmod: {file}: not loaded (rs2nomod)");
            continue;
        }
        let data = unsafe { core::slice::from_raw_parts(phys::phys_to_virt(m.base), m.len as usize) };
        if crate::drvproc::chosen(file) {
            crate::drvproc::hold(file, data);
            continue;
        }
        if let Err(e) = load(file, data, "") {
            crate::println!("kmod: {e}");
        }
    }
}

/// What to do about module signatures (`rs2modsig=` on the command line).
#[derive(Clone, Copy, PartialEq)]
enum SigPolicy {
    /// Not checked.
    Off,
    /// Checked; a module that is not signed by the kernel's key loads with
    /// a warning (but not one whose signature by that key is wrong).
    Warn,
    /// Only modules signed by the kernel's key load.
    Require,
}

fn policy() -> SigPolicy {
    for w in crate::boot_info().cmdline().split_whitespace() {
        if let Some(v) = w.get(..10).filter(|k| k.eq_ignore_ascii_case("rs2modsig=")).map(|_| &w[10..]) {
            if v.eq_ignore_ascii_case("off") {
                return SigPolicy::Off;
            }
            if v.eq_ignore_ascii_case("require") {
                return SigPolicy::Require;
            }
            return SigPolicy::Warn;
        }
    }
    SigPolicy::Warn
}

/// "signed", "unsigned", or "not checked" (rs2modsig=off).
pub(crate) fn sig_label(signed: bool) -> &'static str {
    match (signed, policy()) {
        (true, _) => "signed",
        (false, SigPolicy::Off) => "not checked",
        _ => "unsigned",
    }
}

/// The public key modules are signed with (`cargo xtask` builds the kernel
/// with it in `RS2_MODULE_KEY`).
fn module_key() -> Option<[u8; 32]> {
    let h = option_env!("RS2_MODULE_KEY")?.as_bytes();
    if h.len() != 64 {
        return None;
    }
    let nib = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut k = [0u8; 32];
    for (i, b) in k.iter_mut().enumerate() {
        *b = nib(h[2 * i])? << 4 | nib(h[2 * i + 1])?;
    }
    Some(k)
}

/// Check `data`'s signature trailer by the policy: the file without it,
/// and whether it was signed by the kernel's key.
fn check_signature<'a>(file: &str, data: &'a [u8]) -> Result<(&'a [u8], bool), String> {
    use rs2crypto::ed25519;
    let signed = rs2_ddk::signing::split(data);
    let body = signed.as_ref().map_or(data, |s| s.body);
    let policy = policy();
    if policy == SigPolicy::Off {
        return Ok((body, false));
    }
    let why = match (&signed, module_key()) {
        (None, _) => "not signed",
        (Some(_), None) => "signed, but this kernel has no module key",
        (Some(s), Some(k)) if s.fingerprint != ed25519::fingerprint(&k) => "signed with another key",
        (Some(s), Some(k)) => {
            if ed25519::verify(&k, s.body, &s.signature) {
                return Ok((body, true));
            }
            // Ours, but altered since.
            return Err(alloc::format!("{file}: bad signature (the file was changed after signing)"));
        }
    };
    if policy == SigPolicy::Require {
        return Err(alloc::format!("{file}: {why} (rs2modsig=require)"));
    }
    crate::println!("kmod: warning: {file}: {why}");
    Ok((body, false))
}

/// The PCI functions the module in `data` drives, without loading it (its
/// signature is checked).
pub(crate) fn pci_ids(file: &str, data: &[u8]) -> Result<Vec<PciMatch>, String> {
    // Anywhere: nothing of it runs or is mapped.
    const AT: u64 = 1 << 32;
    let b = build(file, data, |_| Ok(AT), |_| Some(AT))?;
    let read = |off: u64, out: &mut [u8]| {
        out.iter_mut().enumerate().all(|(i, x)| {
            let o = off + i as u64;
            let Some(&f) = b.frames.get((o / PAGE) as usize) else { return false };
            *x = unsafe { *phys::phys_to_virt(f).add((o % PAGE) as usize) };
            true
        })
    };
    let field = |off: usize| {
        let mut w = [0u8; 8];
        (read(b.desc + off as u64, &mut w)).then_some(u64::from_le_bytes(w))
    };
    let mut ids = Vec::new();
    if let (Some(at), Some(n)) = (field(core::mem::offset_of!(ModuleInfo, pci_ids)), field(core::mem::offset_of!(ModuleInfo, pci_count))) {
        for i in 0..n.min(rs2_ddk::process::PCI_MAX as u64) {
            let mut raw = [0u8; core::mem::size_of::<PciMatch>()];
            if at < AT || !read(at - AT + i * raw.len() as u64, &mut raw) {
                break;
            }
            ids.push(unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const PciMatch) });
        }
    }
    b.frames.iter().for_each(|&f| phys::free(f));
    Ok(ids)
}

/// Whether the command line keeps the module `file` from loading:
/// `rs2nomod` keeps all of them (`file` None asks only that),
/// `rs2nomod=A.KMD,B.KMD` the ones named.
pub(crate) fn skipped(file: Option<&str>) -> bool {
    crate::boot_info().cmdline().split_whitespace().any(|w| {
        if w.eq_ignore_ascii_case("rs2nomod") {
            return true;
        }
        match (file, w.get(..9)) {
            (Some(f), Some(k)) if k.eq_ignore_ascii_case("rs2nomod=") => w[9..].split(',').any(|n| n.eq_ignore_ascii_case(f)),
            _ => false,
        }
    })
}

/// The `.KMD` file a CONFIG.SYS `BASEDEV=`/`DEVICE=` statement names
/// ("BASEDEV=PCNET.KMD" as `config::Config::drivers` keeps it), and the
/// words after it.
fn module_line(line: &str) -> Option<(&str, &str)> {
    let (key, val) = line.split_once('=')?;
    if !(key.trim().eq_ignore_ascii_case("BASEDEV") || key.trim().eq_ignore_ascii_case("DEVICE")) {
        return None;
    }
    let val = val.trim();
    let (path, args) = val.split_once(char::is_whitespace).map_or((val, ""), |(p, a)| (p, a.trim()));
    path.to_ascii_uppercase().ends_with(".KMD").then_some((path, args))
}

/// Whether a CONFIG.SYS driver statement loads a module.
pub fn is_module_line(line: &str) -> bool {
    module_line(line).is_some()
}

/// Load the modules CONFIG.SYS names (`BASEDEV=PCNET.KMD`,
/// `DEVICE=C:\DRIVERS\X.KMD /ARG`), then offer the PCI functions still
/// without a driver to them. A name without a path is looked for in
/// `C:\OS2\BOOT`; the words after it go to the module's `init`. A module
/// already loaded under the same file name (from the boot loader) is not
/// loaded twice. `lines` are the statements as `config::Config::drivers`
/// keeps them ("BASEDEV=PCNET.KMD").
pub fn load_config_modules(lines: &[String]) {
    let mut new: Vec<String> = Vec::new();
    for line in lines {
        let Some((path, args)) = module_line(line) else { continue };
        let file = path.rsplit(['\\', '/', ':']).next().unwrap_or(path).to_ascii_uppercase();
        if skipped(None) || skipped(Some(&file)) {
            crate::println!("kmod: {file}: not loaded (rs2nomod)");
            continue;
        }
        if LOADED.lock().iter().any(|m| m.file.eq_ignore_ascii_case(&file)) {
            crate::println!("kmod: {file}: already loaded");
            continue;
        }
        if crate::drvproc::known(&file) {
            crate::println!("kmod: {file}: already loaded, in a process");
            continue;
        }
        let full = if path.contains(':') {
            String::from(path)
        } else if let Some(p) = path.strip_prefix('\\') {
            alloc::format!("C:\\{p}")
        } else if path.contains('\\') {
            alloc::format!("C:\\{path}")
        } else {
            alloc::format!("C:\\OS2\\BOOT\\{path}")
        };
        let Some(data) = crate::fs::read_file(&full) else {
            crate::println!("kmod: {file}: {full} not found");
            continue;
        };
        if crate::drvproc::chosen(&file) && crate::drvproc::start_chosen(&file, data.clone(), args) {
            continue;
        }
        match load(&file, &data, args) {
            Ok(_) => new.push(file),
            Err(e) => crate::println!("kmod: {e}"),
        }
    }
    if !new.is_empty() {
        crate::drivers::offer_to_modules(&new);
        crate::drivers::mount_module_disks();
    }
}

/// Call `f` with the file of the module holding `addr` and the offset in
/// it (backtraces). Allocates nothing and does not wait for the lock: it
/// runs on the panic path.
pub fn locate(addr: u64, f: impl FnOnce(&str, u64)) -> bool {
    if !(BASE..END).contains(&addr) {
        return false;
    }
    let Some(l) = LOADED.try_lock() else { return false };
    match l.iter().find(|m| (m.base..m.base + m.size).contains(&addr)) {
        Some(m) => {
            f(&m.file, addr - m.base);
            true
        }
        None => false,
    }
}

/// Load the module file `path` (KMOD LOAD, Rs2ModLoad) with `args`, then
/// offer it the PCI functions without a driver and mount its disks.
pub fn load_path(path: &str, args: &str) -> Result<String, String> {
    let file = path.rsplit(['\\', '/', ':']).next().unwrap_or(path).to_ascii_uppercase();
    if crate::drvproc::runs(&file) {
        return Err(alloc::format!("{file}: already loaded"));
    }
    if LOADED.lock().iter().any(|m| m.file.eq_ignore_ascii_case(&file)) {
        return Err(alloc::format!("{file}: already loaded"));
    }
    let data = crate::fs::read_file(path).ok_or_else(|| alloc::format!("{path} not found"))?;
    let name = load(&file, &data, args)?;
    crate::drivers::offer_to_modules(core::slice::from_ref(&file));
    crate::drivers::mount_module_disks();
    Ok(name)
}

/// The loaded modules, a line each: file, name, base, size in KB, and
/// "unloadable" or "failed" (KMOD, Rs2ModList).
pub fn list() -> String {
    let mut s = String::new();
    for m in LOADED.lock().iter() {
        let mut flags = Vec::new();
        if m.exit.is_some() {
            flags.push("unloadable");
        }
        if m.failed {
            flags.push("failed");
        }
        flags.push(sig_label(m.signed));
        s += &alloc::format!("{}\t{}\t{:#x}\t{}\t{}\n", m.file, m.name, m.base, m.size / 1024, flags.join(","));
    }
    s + &crate::drvproc::list()
}

/// How long unloading waits for calls under way and for threads.
const UNLOAD_WAIT_MS: u64 = 5000;

/// Before the machine restarts or goes off: drivers whose device runs
/// firmware of its own end it. An NVIDIA GPU left with GSP-RM running may
/// not come back from its next reset (docs/NVIDIA.md).
pub fn before_power_off() {
    const FIRMWARE: &str = "NVGPU.KMD";
    if LOADED.lock().iter().any(|m| m.file == FIRMWARE) {
        if let Err(e) = unload(FIRMWARE) {
            crate::println!("kmod: {e}");
        }
    }
}

/// Unload the module `file` ("PCNET.KMD"; KMOD UNLOAD, Rs2ModUnload).
pub fn unload(file: &str) -> Result<(), String> {
    let file = &*file.to_ascii_uppercase();
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
    if crate::drvproc::known(file) {
        return crate::drvproc::unload(file);
    }
    let (gate, exit, cleanup) = {
        let l = LOADED.lock();
        let Some(m) = l.iter().find(|m| m.file == file) else {
            return fail("not loaded");
        };
        let (Some(exit), Some(cleanup)) = (m.exit, m.cleanup) else {
            return fail("cannot be unloaded (no exit entry: built before DDK 1.2, or without exit:)");
        };
        (m.gate.clone(), exit, cleanup)
    };
    let mut alone = None;
    Gate::wait(UNLOAD_WAIT_MS, || {
        alone = gate.change();
        alone.is_some()
    });
    if alone.is_none() {
        return fail("it is still starting, or being unloaded");
    }
    if !LOADED.lock().iter().any(|m| m.gate.id == gate.id) {
        return fail("not loaded");
    }

    // Its disks: not while a volume on one is mounted.
    let disks: Vec<_> = gate.disks.lock().clone();
    if !disks.is_empty() {
        let back = crate::drivers::forget_disks(&disks);
        // Ours, the gate's and this list's: anything more is a volume.
        if disks.iter().any(|d| Arc::strong_count(d) > 2) {
            crate::drivers::restore_disks(back);
            return fail("a volume on its disk is in use");
        }
    }

    // No more calls into it; sound output detached first (it stops the
    // hardware through the module).
    crate::audio::detach_owner(gate.id);
    crate::ddk::detach_owner(gate.id);
    gate.open.store(false, Ordering::SeqCst);
    if !Gate::wait(UNLOAD_WAIT_MS, || gate.inflight.load(Ordering::SeqCst) == 0) {
        return fail("calls into it do not finish; left loaded but closed");
    }

    // Its threads are told to end, and it stops its hardware.
    for t in gate.thread_handles.lock().iter() {
        crate::task::sched::kill(t);
    }
    unsafe { exit() };
    if !Gate::wait(UNLOAD_WAIT_MS * 3, || gate.threads.load(Ordering::SeqCst) == 0) {
        return fail(&alloc::format!("{} of its threads do not end; left loaded but closed", gate.threads.load(Ordering::SeqCst)));
    }

    // Its interrupt handlers go.
    gate.irq_open.store(false, Ordering::SeqCst);
    crate::ddk::free_irqs(&gate);
    if !Gate::wait(UNLOAD_WAIT_MS, || gate.inflight.load(Ordering::SeqCst) == 0) {
        return fail("an interrupt handler does not return; left loaded but closed");
    }

    // It frees what it registered; then the image goes.
    unsafe { cleanup() };
    crate::drivers::registry::release(file);
    gate.disks.lock().clear();
    gate.thread_handles.lock().clear();
    let m = {
        let mut l = LOADED.lock();
        let Some(i) = l.iter().position(|m| m.gate.id == gate.id) else { return fail("vanished") };
        l.remove(i)
    };
    let root = paging::kernel_root();
    for p in 0..m.frames.len() as u64 {
        paging::unmap(root, m.base + p * PAGE);
    }
    crate::smp::tlb_shootdown(u64::MAX);
    for f in m.frames {
        phys::free(f);
    }
    crate::println!("kmod: {file} unloaded");
    Ok(())
}
