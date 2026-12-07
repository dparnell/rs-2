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
//! Modules are not unloaded: interrupt handlers, threads and network
//! adapters they registered keep pointing into them.

use alloc::string::String;
use alloc::vec::Vec;

use rs2_ddk::{ModuleInfo, PciMatch};

use crate::mm::paging::{self, GLOBAL, NO_EXEC, WRITABLE};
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
}

/// A module's PCI driver, as the registry offers functions to it.
pub struct PciModule {
    pub file: String,
    pub ids: &'static [PciMatch],
    pub probe: unsafe extern "C" fn(*const rs2_ddk::PciDevice) -> i32,
}

/// The loaded modules that drive PCI functions, in load order.
pub fn pci_drivers() -> Vec<PciModule> {
    LOADED
        .lock()
        .iter()
        .filter(|m| !m.pci_ids.is_empty() && !m.failed)
        .filter_map(|m| Some(PciModule { file: m.file.clone(), ids: m.pci_ids, probe: m.info.probe? }))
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

/// Load a module from `data` (the file `file`) and run its `init` with
/// `args`. Returns the module's name.
pub fn load(file: &str, data: &[u8], args: &str) -> Result<String, String> {
    let fail = |why: &str| Err(alloc::format!("{file}: {why}"));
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
    let base = {
        let mut next = NEXT.lock();
        if *next + size + PAGE > END {
            return fail("module region full");
        }
        let b = *next;
        *next += size + PAGE;
        b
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
                    } else if let Some(a) = crate::ddk::lookup(s.name) {
                        a as u64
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
    let desc_size = core::mem::size_of::<ModuleInfo>() as u64;
    if desc.value.checked_add(desc_size).is_none_or(|e| e > size) {
        img.free();
        return fail("rs2_module outside the image");
    }
    let mut raw = [0u8; 16];
    for (k, b) in raw.iter_mut().enumerate() {
        let at = desc.value + k as u64;
        *b = unsafe { *phys::phys_to_virt(img.frames[(at / PAGE) as usize] + at % PAGE) };
    }
    let (magic, major, minor, dsize) = (u32le(&raw, 0).unwrap(), u16le(&raw, 4).unwrap(), u16le(&raw, 6).unwrap(), u32le(&raw, 8).unwrap());
    if magic != rs2_ddk::MODULE_MAGIC || (dsize as u64) < desc_size {
        img.free();
        return fail("rs2_module is not a module descriptor");
    }
    if !rs2_ddk::compatible((rs2_ddk::DDK_MAJOR, rs2_ddk::DDK_MINOR), (major, minor)) {
        img.free();
        return fail(&alloc::format!("built for DDK {major}.{minor}, this kernel offers {}.{}", rs2_ddk::DDK_MAJOR, rs2_ddk::DDK_MINOR));
    }

    // Map it.
    let root = paging::kernel_root();
    for (p, &frame) in img.frames.iter().enumerate() {
        let mut flags = GLOBAL;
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
    let info: &'static ModuleInfo = unsafe { &*((base + desc.value) as *const ModuleInfo) };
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
    crate::println!("kmod: {file}: {name}, DDK {major}.{minor}, at {base:#x}, {} KB, {} PCI matches", size / 1024, pci_ids.len());

    // Listed before init runs, so a backtrace through init names it.
    LOADED.lock().push(Loaded { file: String::from(file), name: name.clone(), base, size, info, pci_ids, failed: false });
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
        if let Err(e) = load(file, data, "") {
            crate::println!("kmod: {e}");
        }
    }
}

/// Whether the command line keeps the module `file` from loading:
/// `rs2nomod` keeps all of them (`file` None asks only that),
/// `rs2nomod=A.KMD,B.KMD` the ones named.
fn skipped(file: Option<&str>) -> bool {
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
