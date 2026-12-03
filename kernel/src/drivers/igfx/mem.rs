//! GPU memory for programs (docs/GPU.md, Intel Gen9 stage 3).
//!
//! A buffer object (`Bo`) is pages of system memory. Skylake shares its
//! LLC between the CPU and the GPU, so the CPU's cached view of a buffer
//! object stays coherent with what the GPU reads and writes through
//! cached (PAT WB) mappings.
//!
//! An address space (`Vm`) is a 4-level, 48-bit per-process GTT (PPGTT),
//! as in i915's gen8_ppgtt.c. Buffer objects are bound at addresses the
//! caller picks (softpin). Every entry with nothing behind it, at every
//! level, points at a shared scratch table or the scratch page, so a
//! stray GPU access lands in the scratch page instead of faulting.
//!
//! The private PAT (the cache types PTEs select) and the MOCS tables
//! (the cache types surfaces select) are i915's for Skylake.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use super::Mmio;
use super::regs::*;
use crate::mm::phys;
use crate::sync::SpinLock;

const PAGE: u64 = 4096;
const ENTRIES: usize = 512;
/// Bits of GPU virtual address in a 4-level PPGTT.
pub const VA_BITS: u32 = 48;
const PRESENT: u64 = 1 << 0;
const RW: u64 = 1 << 1;
const ADDR: u64 = 0x7f_ffff_f000;

/// The cache type a PTE selects (bdw_setup_private_ppat's entries).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cache {
    /// Write-back in the LLC and eLLC (PAT 4): ordinary objects.
    Cached,
    /// Uncached (PAT 3).
    Uncached,
    /// Write-back, eLLC only (PAT 2): scanout.
    Display,
}

impl Cache {
    /// PWT (bit 3), PCD (bit 4) and PAT (bit 7) select the PAT entry.
    fn bits(self) -> u64 {
        match self {
            Cache::Cached => 1 << 7,
            Cache::Uncached => 1 << 3 | 1 << 4,
            Cache::Display => 1 << 4,
        }
    }
}

/// i915's private PAT for Gen9 (bdw_setup_private_ppat): memory type in
/// bits 1:0 (WB 3, WT 2, WC 1, UC 0), target cache in bits 3:2, LRU age
/// in bits 5:4.
pub fn pat_value() -> u64 {
    const WB: u64 = 3;
    const WC: u64 = 1;
    const UC: u64 = 0;
    const LLC: u64 = 1 << 2;
    const LLCELLC: u64 = 2 << 2;
    const ELLC_OVERRIDE: u64 = 0;
    let age = |x: u64| x << 4;
    let ppat = |i: u64, x: u64| x << (i * 8);
    let pat = ppat(0, WB | LLC)
        | ppat(1, WC | LLCELLC)
        | ppat(2, WB | ELLC_OVERRIDE)
        | ppat(3, UC)
        | ppat(4, WB | LLCELLC | age(0))
        | ppat(5, WB | LLCELLC | age(1))
        | ppat(6, WB | LLCELLC | age(2))
        | ppat(7, WB | LLCELLC | age(3));
    pat
}

pub fn program_pat(m: &Mmio) {
    let pat = pat_value();
    m.w(PRIVATE_PAT_LO, pat as u32);
    m.w(PRIVATE_PAT_HI, (pat >> 32) as u32);
}

pub const MOCS_ENTRIES: u32 = 64;
/// The MOCS indexes Mesa uses (I915_MOCS_UNCACHED, _PTE, _CACHED).
pub const MOCS_UNCACHED: u32 = 0;
pub const MOCS_PTE: u32 = 1;
pub const MOCS_CACHED: u32 = 2;

/// Skylake's MOCS entry `i` (skl_mocs_table): the (e)LLC control value and
/// the L3 control value. Unused entries take the PTE entry's values.
pub fn mocs_entry(i: u32) -> (u32, u16) {
    const LE_UC: u32 = 1;
    const LE_WB: u32 = 3;
    const LE_TC_LLC: u32 = 1 << 2;
    const LE_TC_LLC_ELLC: u32 = 2 << 2;
    const LE_LRUM3: u32 = 3 << 4;
    const L3_UC: u16 = 1 << 4;
    const L3_WB: u16 = 3 << 4;
    match i {
        MOCS_UNCACHED => (LE_UC | LE_TC_LLC_ELLC, L3_UC),
        MOCS_CACHED => (LE_WB | LE_TC_LLC_ELLC | LE_LRUM3, L3_WB),
        63 => (LE_WB | LE_TC_LLC | LE_LRUM3, L3_UC),
        _ => (LE_LRUM3, L3_WB),
    }
}

/// The render engine's MOCS table and the L3 table (intel_mocs_init_engine);
/// both are lost when the engine is reset.
pub fn program_mocs(m: &Mmio) {
    for i in 0..MOCS_ENTRIES {
        m.w(GFX_MOCS + i * 4, mocs_entry(i).0);
    }
    for i in 0..MOCS_ENTRIES / 2 {
        m.w(LNCFCMOCS + i * 4, mocs_entry(2 * i).1 as u32 | (mocs_entry(2 * i + 1).1 as u32) << 16);
    }
}

fn table(p: u64) -> *mut u64 {
    phys::phys_to_virt(p) as *mut u64
}

fn flush(p: *const u8, len: usize) {
    let start = p as usize & !63;
    for a in (start..p as usize + len).step_by(64) {
        unsafe { core::arch::x86_64::_mm_clflush(a as *const u8) };
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

fn fill_table(p: u64, entry: u64) {
    let t = table(p);
    for i in 0..ENTRIES {
        unsafe { t.add(i).write_volatile(entry) };
    }
    flush(t as *const u8, PAGE as usize);
}

/// The scratch page and the scratch page table, directory and directory
/// pointer table: [page, pt, pd, pdp].
static SCRATCH: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn scratch(level: usize) -> u64 {
    SCRATCH[level].load(Ordering::Relaxed)
}

/// The entry a table at `level` (0 = page table) holds where nothing is
/// bound.
fn scratch_entry(level: usize) -> u64 {
    if level == 0 {
        scratch(0) | PRESENT | RW | Cache::Cached.bits()
    } else {
        scratch(level) | PRESENT | RW
    }
}

/// Set up the scratch page and tables once.
pub fn init_scratch() -> bool {
    if scratch(0) != 0 {
        return true;
    }
    let mut pages = [0u64; 4];
    for p in pages.iter_mut() {
        match phys::alloc() {
            Some(a) => *p = a,
            None => return false,
        }
    }
    SCRATCH[0].store(pages[0], Ordering::Relaxed);
    for level in 1..4 {
        SCRATCH[level].store(pages[level], Ordering::Relaxed);
        fill_table(pages[level], scratch_entry(level - 1));
    }
    true
}

/// The scratch page, for global GTT entries with nothing behind them.
pub fn scratch_page() -> u64 {
    scratch(0)
}

/// Pages of system memory for the GPU, freed when the last reference
/// (a binding or an owner) goes; or pages something else owns (a program's
/// shared-memory object), kept alive while the GPU can see them.
pub struct Bo {
    pages: Vec<u64>,
    owner: Option<Arc<dyn core::any::Any + Send + Sync>>,
}

impl Bo {
    pub fn new(bytes: usize) -> Option<Arc<Bo>> {
        let n = (bytes as u64).div_ceil(PAGE).max(1) as usize;
        let mut bo = Bo { pages: Vec::with_capacity(n), owner: None };
        for _ in 0..n {
            bo.pages.push(phys::alloc_user()?);
        }
        Some(Arc::new(bo))
    }

    /// `pages` belonging to `owner`, which this keeps.
    pub fn wrap(pages: Vec<u64>, owner: Arc<dyn core::any::Any + Send + Sync>) -> Arc<Bo> {
        Arc::new(Bo { pages, owner: Some(owner) })
    }

    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    pub fn size(&self) -> u64 {
        self.pages.len() as u64 * PAGE
    }

    pub fn phys(&self, page: usize) -> u64 {
        self.pages[page]
    }

    fn ptr(&self, off: u64) -> *mut u32 {
        unsafe { phys::phys_to_virt(self.pages[(off / PAGE) as usize]).add((off % PAGE) as usize) as *mut u32 }
    }

    pub fn read(&self, off: u64) -> u32 {
        unsafe { self.ptr(off).read_volatile() }
    }

    pub fn write(&self, off: u64, v: u32) {
        unsafe { self.ptr(off).write_volatile(v) }
    }

    pub fn write_all(&self, off: u64, v: &[u32]) {
        for (i, x) in v.iter().enumerate() {
            self.write(off + i as u64 * 4, *x);
        }
    }
}

impl Drop for Bo {
    fn drop(&mut self) {
        if self.owner.is_some() {
            return;
        }
        for &p in &self.pages {
            phys::free(p);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VmError {
    /// Not page aligned, or past the 48-bit address space.
    BadAddress,
    /// Overlaps something already bound.
    Busy,
    NoMemory,
}

impl core::fmt::Display for VmError {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str(match self {
            VmError::BadAddress => "bad GPU address",
            VmError::Busy => "GPU address range in use",
            VmError::NoMemory => "out of memory for page tables",
        })
    }
}

struct Binding {
    bo: Arc<Bo>,
    cache: Cache,
}

struct Inner {
    pml4: u64,
    /// Page tables, directories and directory pointer tables (not the
    /// PML4 or the scratch tables), freed with the address space.
    tables: Vec<u64>,
    binds: BTreeMap<u64, Binding>,
}

impl Inner {
    /// The PTE for `va`, making tables on the way when `create`.
    fn pte(&mut self, va: u64, create: bool) -> Option<*mut u64> {
        let mut t = self.pml4;
        for level in (1..4).rev() {
            let shift = 12 + 9 * level as u64;
            let e = unsafe { table(t).add(((va >> shift) & 511) as usize) };
            let cur = unsafe { e.read_volatile() };
            if cur & ADDR == scratch(level) {
                if !create {
                    return None;
                }
                let new = phys::alloc()?;
                fill_table(new, scratch_entry(level - 1));
                self.tables.push(new);
                unsafe { e.write_volatile(new | PRESENT | RW) };
                flush(e as *const u8, 8);
                t = new;
            } else {
                t = cur & ADDR;
            }
        }
        Some(unsafe { table(t).add(((va >> 12) & 511) as usize) })
    }
}

/// A per-process GPU address space.
pub struct Vm {
    inner: SpinLock<Inner>,
}

impl Vm {
    pub fn new() -> Option<Arc<Vm>> {
        if scratch(0) == 0 {
            return None;
        }
        let pml4 = phys::alloc()?;
        fill_table(pml4, scratch_entry(3));
        Some(Arc::new(Vm { inner: SpinLock::new(Inner { pml4, tables: Vec::new(), binds: BTreeMap::new() }) }))
    }

    /// Physical address of the PML4, for the context image.
    pub fn pml4(&self) -> u64 {
        self.inner.lock().pml4
    }

    /// Bind all of `bo` at `va`. The GPU sees it from the next request
    /// (each request invalidates the GPU's TLBs).
    pub fn bind(&self, va: u64, bo: &Arc<Bo>, cache: Cache) -> Result<(), VmError> {
        let size = bo.size();
        if va % PAGE != 0 || va.checked_add(size).is_none_or(|end| end > 1 << VA_BITS) {
            return Err(VmError::BadAddress);
        }
        let mut g = self.inner.lock();
        if let Some((&at, b)) = g.binds.range(..va + size).next_back() {
            if at + b.bo.size() > va {
                return Err(VmError::Busy);
            }
        }
        for i in 0..bo.pages() {
            let a = va + i as u64 * PAGE;
            let Some(e) = g.pte(a, true) else {
                for j in 0..i {
                    if let Some(e) = g.pte(va + j as u64 * PAGE, false) {
                        unsafe { e.write_volatile(scratch_entry(0)) };
                        flush(e as *const u8, 8);
                    }
                }
                return Err(VmError::NoMemory);
            };
            unsafe { e.write_volatile(bo.phys(i) | PRESENT | RW | cache.bits()) };
            flush(e as *const u8, 8);
        }
        g.binds.insert(va, Binding { bo: bo.clone(), cache });
        Ok(())
    }

    /// Unbind what was bound at `va`; the GPU stops seeing it from the next
    /// request, so the caller keeps the object until any request using it
    /// is done.
    pub fn unbind(&self, va: u64) -> Option<Arc<Bo>> {
        let mut g = self.inner.lock();
        let b = g.binds.remove(&va)?;
        for i in 0..b.bo.pages() {
            if let Some(e) = g.pte(va + i as u64 * PAGE, false) {
                unsafe { e.write_volatile(scratch_entry(0)) };
                flush(e as *const u8, 8);
            }
        }
        Some(b.bo)
    }

    /// The starts of the bindings that overlap `va`..`va + size`.
    pub fn overlapping(&self, va: u64, size: u64) -> Vec<u64> {
        let g = self.inner.lock();
        let mut v: Vec<u64> = g.binds.range(va..va.saturating_add(size)).map(|(&a, _)| a).collect();
        if let Some((&a, b)) = g.binds.range(..va).next_back() {
            if a + b.bo.size() > va {
                v.insert(0, a);
            }
        }
        v
    }

    /// What is bound at `va` (the start of a binding).
    pub fn lookup(&self, va: u64) -> Option<(Arc<Bo>, Cache)> {
        self.inner.lock().binds.get(&va).map(|b| (b.bo.clone(), b.cache))
    }

    /// The physical page `va` maps to, by walking the tables as the GPU
    /// does (None for the scratch page).
    pub fn translate(&self, va: u64) -> Option<u64> {
        let mut g = self.inner.lock();
        let e = g.pte(va, false)?;
        let p = unsafe { e.read_volatile() } & ADDR;
        (p != scratch(0)).then_some(p)
    }

    /// Page tables in use (not counting the PML4).
    pub fn table_count(&self) -> usize {
        self.inner.lock().tables.len()
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        let g = self.inner.lock();
        for &t in &g.tables {
            phys::free(t);
        }
        phys::free(g.pml4);
    }
}

/// `igfxmemtest`: the page table code on the CPU alone (no GPU needed):
/// binding, walking, overlaps, unbinding and freeing.
pub fn cpu_test() {
    let ok = |b: bool| if b { "PASS" } else { "FAIL" };
    if !init_scratch() {
        crate::println!("igfx-mem: FAIL: no scratch page");
        return;
    }
    let frames0 = phys::free_count();
    {
        let (Some(vm), Some(x), Some(z)) = (Vm::new(), Bo::new(4096), Bo::new(32 * 4096)) else {
            crate::println!("igfx-mem: FAIL: out of memory");
            return;
        };
        const VA_X: u64 = 0x7f12_3400_0000;
        const VA_Z: u64 = (1 << 30) - 16 * 4096;
        let r = (vm.bind(VA_X, &x, Cache::Cached), vm.bind(VA_Z, &z, Cache::Uncached));
        let walk = (0..32).filter(|&i| vm.translate(VA_Z + i * 4096) != Some(z.phys(i as usize))).count();
        crate::println!(
            "igfx-mem: {}: bind {:?}, {} of 32 pages across 1 GB mistranslated, {:#x} -> {:?} (want {:#x}), {} tables",
            ok(r == (Ok(()), Ok(())) && walk == 0 && vm.translate(VA_X) == Some(x.phys(0))),
            r,
            walk,
            VA_X,
            vm.translate(VA_X),
            x.phys(0),
            vm.table_count()
        );
        let bad = (
            vm.bind(VA_Z + 31 * 4096, &x, Cache::Cached),
            vm.bind(VA_Z - 4096, &z, Cache::Cached),
            vm.bind(1 << 48, &x, Cache::Cached),
            vm.bind(VA_X + 12, &x, Cache::Cached),
            vm.bind(VA_Z - 4096, &x, Cache::Cached),
        );
        crate::println!(
            "igfx-mem: {}: overlaps and bad addresses refused: {:?}",
            ok(bad == (Err(VmError::Busy), Err(VmError::Busy), Err(VmError::BadAddress), Err(VmError::BadAddress), Ok(()))),
            bad
        );
        let gone = vm.unbind(VA_Z).is_some();
        let left = (0..32).filter(|&i| vm.translate(VA_Z + i * 4096).is_some()).count();
        crate::println!(
            "igfx-mem: {}: unbound ({gone}), {left} pages still mapped, neighbour {:?}, address not bound {:?}",
            ok(gone && left == 0 && vm.translate(VA_Z - 4096) == Some(x.phys(0)) && vm.translate(0x5555_0000_0000).is_none()),
            vm.translate(VA_Z - 4096).map(|p| p == x.phys(0)),
            vm.translate(0x5555_0000_0000)
        );
    }
    let frames = phys::free_count() as i64 - frames0 as i64;
    crate::println!("igfx-mem: {}: everything freed ({frames:+} frames)", ok(frames.abs() < 4));
}
