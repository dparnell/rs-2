//! OS/2 process address spaces.
//!
//! Layout (as OS/2 Warp 4.5 kernels arrange it, docs/ARCHITECTURE.md
//! "Memory layout"):
//!
//! ```text
//! 0x00000000  unused first 64 KB (null pointer trap)
//! 0x00010000  private arena, allocated bottom up
//!     ...
//!             shared arena, allocated top down, same addresses in every
//!             process (system DLLs, shared memory, the API gate)
//! 0x20000000  end of the tiled region; high private arena, bottom up
//!     ...
//!             high shared arena, top down
//! limit       VIRTUALADDRESSLIMIT (default 1 GB): above it only big stacks of
//!             64-bit programs' threads
//! ```
//!
//! Every memory object starts on a 64 KB boundary. LDT entry `n` describes
//! the 64 KB tile at linear `n << 16`, so a 16:16 pointer `sel:off` and the
//! flat address `(sel >> 3) << 16 | off` are interchangeable. Objects above
//! 512 MB ("high memory", DosAllocMem's OBJ_ANY) have no tiles: 16-bit code
//! cannot reach them.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::arch::gdt::{self, access, descriptor};
use crate::mm::paging::{self, PRESENT, USER, WRITABLE};
use crate::mm::phys;
use crate::sync::SpinLock;

pub const PAGE: u32 = 4096;
pub const TILE: u32 = 0x1_0000;
pub const ARENA_START: u32 = 0x0001_0000;
pub const TILED_TOP: u32 = 0x2000_0000;
/// Lowest address the shared arena grows down to. DLL objects asking for a
/// base below it (the linker default 0x10000 of application DLLs) are
/// relocated, as OS/2 does, since that range belongs to private arenas.
pub const SHARED_FLOOR: u32 = 0x0400_0000;
/// The API gate occupies the top 128 KB of the shared arena.
pub const GATE_BASE: u32 = 0x1ffe_0000;
pub const GATE_SIZE: u32 = 0x2_0000;
pub const LDT_ENTRIES: usize = 8192;

/// Start of the high arenas.
pub const HIGH_BASE: u32 = TILED_TOP;

/// CONFIG.SYS VIRTUALADDRESSLIMIT, in MB: IBM's default, the smallest
/// value (no high memory) and rs2's largest (IBM's kernels stop at 3072,
/// as their own system arena lies above the limit; rs2 keeps nothing in
/// the low 4 GB, and leaves the top 64 MB unused so that no object's end
/// wraps to 0).
pub const LIMIT_DEFAULT_MB: u32 = 1024;
pub const LIMIT_MIN_MB: u32 = 512;
pub const LIMIT_MAX_MB: u32 = 4032;

static LIMIT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(LIMIT_DEFAULT_MB << 20);

/// The virtual address limit: the end of the high arenas (0x20000000 when
/// there is no high memory).
pub fn limit() -> u32 {
    LIMIT.load(core::sync::atomic::Ordering::Relaxed)
}

/// True if the system has high memory (VIRTUALADDRESSLIMIT above 512).
pub fn has_high() -> bool {
    limit() > HIGH_BASE
}

/// Set VIRTUALADDRESSLIMIT (MB) at start-up, as IBM's kernel takes it:
/// decimal, 512 to the maximum (else rejected), rounded up to 64 MB.
pub fn set_limit_mb(mb: u32) -> Result<u32, ()> {
    if !(LIMIT_MIN_MB..=LIMIT_MAX_MB).contains(&mb) {
        return Err(());
    }
    let bytes = (mb << 20).next_multiple_of(0x400_0000);
    LIMIT.store(bytes, core::sync::atomic::Ordering::Relaxed);
    Ok(bytes >> 20)
}

/// IBM keeps an eighth of the high region for each side: the high private
/// arena never reaches the top eighth, the high shared arena never the
/// bottom one; between them the boundary moves with use.
fn high_reserve() -> u32 {
    ((limit() - HIGH_BASE) / 8) & !(TILE - 1)
}

/// Highest end of the high private arena.
pub fn high_private_top() -> u32 {
    limit() - high_reserve()
}

/// Lowest address of the high shared arena.
pub fn high_shared_floor() -> u32 {
    HIGH_BASE + high_reserve()
}

/// End of each address space's high private objects (by page-table
/// root), so the high shared arena keeps above all of them. Taken after
/// the shared arena lock, never before.
fn high_private_ends() -> &'static SpinLock<BTreeMap<u64, u32>> {
    static ENDS: SpinLock<BTreeMap<u64, u32>> = SpinLock::new(BTreeMap::new());
    &ENDS
}

/// Lowest high shared reservation (the ceiling of high private objects).
fn lowest_high_shared(a: &BTreeMap<u32, u32>) -> u32 {
    a.range(HIGH_BASE..).next().map_or(limit(), |(&b, _)| b)
}

/// `DosAllocMem` and friends: protection and allocation flags.
pub mod pag {
    pub const READ: u32 = 0x0001;
    pub const WRITE: u32 = 0x0002;
    pub const EXECUTE: u32 = 0x0004;
    pub const GUARD: u32 = 0x0008;
    pub const COMMIT: u32 = 0x0010;
    pub const DECOMMIT: u32 = 0x0020;
    pub const OBJ_TILE: u32 = 0x0040;
    pub const OBJ_PROTECTED: u32 = 0x0080;
    pub const OBJ_GETTABLE: u32 = 0x0100;
    pub const OBJ_GIVEABLE: u32 = 0x0200;
    pub const OBJ_ANY: u32 = 0x0400;
    pub const SHARED: u32 = 0x2000;
    pub const FREE: u32 = 0x4000;
    pub const BASE: u32 = 0x10000;
}

/// How the tiles of an object are described in the LDT.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SegKind {
    /// No LDT descriptors (not tiled).
    None,
    Data,
    /// 16-bit code (execute/read).
    Code16,
    /// 32-bit code, for 16:32 far pointers into flat code.
    Code32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageState {
    Reserved,
    Committed,
    /// Committed, but the first touch raises a guard page exception.
    Guard,
    /// Committed, but every touch of the program's is an access
    /// violation (a debugger's VirtualProtectEx(PAGE_NOACCESS)); the
    /// kernel and the debugger still read and write it.
    NoAccess,
}

/// Memory shared between processes (shared memory, DLL shared objects).
pub struct SharedMem {
    pub base: u32,
    pub size: u32,
    pub name: Option<alloc::string::String>,
    pub flags: u32,
    /// Physical frame per page, 0 until first touched.
    pub frames: SpinLock<Vec<u64>>,
    /// Commit state shared by all mappings.
    pub pages: SpinLock<Vec<PageState>>,
    /// The frames belong to a device (the framebuffer), not to the object.
    pub device: bool,
}

impl SharedMem {
    pub fn new(base: u32, size: u32, flags: u32, name: Option<alloc::string::String>) -> Arc<Self> {
        let n = (size / PAGE) as usize;
        Arc::new(SharedMem {
            base,
            size,
            name,
            flags,
            frames: SpinLock::new(vec![0; n]),
            pages: SpinLock::new(vec![PageState::Reserved; n]),
            device: false,
        })
    }

    /// An object over device memory starting at physical address `phys`.
    pub fn new_device(base: u32, size: u32, flags: u32, phys: u64) -> Arc<Self> {
        let n = (size / PAGE) as usize;
        Arc::new(SharedMem {
            base,
            size,
            name: None,
            flags,
            frames: SpinLock::new((0..n).map(|i| phys + (i as u64) * PAGE as u64).collect()),
            pages: SpinLock::new(vec![PageState::Committed; n]),
            device: true,
        })
    }

    /// Frame for page `i`, allocating a zeroed one on first use.
    pub fn frame(&self, i: usize) -> Option<u64> {
        let mut f = self.frames.lock();
        if f[i] == 0 {
            f[i] = phys::alloc_user()?;
        }
        Some(f[i])
    }
}

impl Drop for SharedMem {
    fn drop(&mut self) {
        for &f in self.frames.lock().iter() {
            if f != 0 && !self.device {
                phys::free(f);
            }
        }
        // Device objects and aliases sit in a private arena (never reserved
        // here): their base may be another object's reservation by now.
        if !self.device {
            shared_arena().lock().remove(&self.base);
        }
    }
}

#[derive(Clone)]
pub enum Backing {
    Private,
    Shared(Arc<SharedMem>),
}

#[derive(Clone)]
pub struct Region {
    pub base: u32,
    /// Size in bytes as requested, rounded up to pages.
    pub size: u32,
    /// `pag::READ | WRITE | EXECUTE` and allocation flags.
    pub flags: u32,
    /// Per-page state for private memory (shared memory keeps its own).
    pub pages: Vec<PageState>,
    pub backing: Backing,
    pub seg: SegKind,
    /// Explicit 16-bit segment limit for the first tile (DosAllocSeg).
    pub seg_limit: Option<u32>,
}

impl Region {
    pub fn end(&self) -> u32 {
        self.base + self.size
    }

    pub fn reserved_end(&self) -> u32 {
        (self.base + self.size).next_multiple_of(TILE)
    }

    fn page_state(&self, i: usize) -> PageState {
        match &self.backing {
            Backing::Private => self.pages[i],
            Backing::Shared(s) => s.pages.lock()[i],
        }
    }

    fn set_page_state(&mut self, i: usize, st: PageState) {
        match &self.backing {
            Backing::Private => self.pages[i] = st,
            Backing::Shared(s) => s.pages.lock()[i] = st,
        }
    }
}

/// Address ranges reserved in the shared arena (by base), shared by all
/// processes so a shared object has one address everywhere.
fn shared_arena() -> &'static SpinLock<BTreeMap<u32, u32>> {
    static ARENA: SpinLock<BTreeMap<u32, u32>> = SpinLock::new(BTreeMap::new());
    &ARENA
}

/// Reserve `size` bytes (rounded to 64 KB) in the shared arena. With
/// `at = Some(addr)` the exact address is required.
pub fn reserve_shared(size: u32, at: Option<u32>) -> Option<u32> {
    reserve_shared_in(size, at, false)
}

/// Reserve in the high shared arena (DosAllocSharedMem with OBJ_ANY, DLL
/// objects marked for high memory). None when there is no room there (or
/// no high memory): callers fall back to the low arena, as IBM's do.
pub fn reserve_shared_high(size: u32) -> Option<u32> {
    if !has_high() {
        return None;
    }
    reserve_shared_in(size, None, true)
}

/// Reserve a DLL's objects (preferred base, size) in the low shared arena
/// as one block, each at its preferred base moved by the same amount: the
/// objects keep their distances from each other. rs2's own DLLs need that
/// (elf2lx: their code reaches their data GOT-relative, without fixups).
/// Returns the amount added to every base; None when there is no room
/// for the block or the bases are not 64 KB aligned.
pub fn reserve_shared_group(objs: &[(u32, u32)]) -> Option<u32> {
    if objs.iter().any(|&(b, _)| b % TILE != 0) {
        return None;
    }
    let lo = objs.iter().map(|&(b, _)| b).min()?;
    let hi = objs.iter().map(|&(b, s)| b as u64 + s.max(1).next_multiple_of(TILE) as u64).max()?;
    let span = u32::try_from(hi - lo as u64).ok()?;
    let mut a = shared_arena().lock();
    let keep = (DLL_WINDOW.0, DLL_WINDOW.1);
    for avoid in [Some(keep), None] {
        let mut top = GATE_BASE;
        loop {
            let Some(base) = top.checked_sub(span).filter(|&b| b >= SHARED_FLOOR) else { break };
            let taken = a.iter().map(|(&b, &s)| (b, s)).chain(avoid.map(|(lo, hi)| (lo, hi - lo)));
            match taken.filter(|&(b, s)| base < b + s && b < base + span).map(|(b, _)| b).min() {
                Some(b) => top = b,
                None => {
                    let delta = base.wrapping_sub(lo);
                    for &(b, s) in objs {
                        a.insert(b.wrapping_add(delta), s.max(1).next_multiple_of(TILE));
                    }
                    return Some(delta);
                }
            }
        }
    }
    None
}

fn reserve_shared_in(size: u32, at: Option<u32>, high: bool) -> Option<u32> {
    let size = size.next_multiple_of(TILE);
    let mut a = shared_arena().lock();
    let overlaps =
        |a: &BTreeMap<u32, u32>, base: u32| a.iter().any(|(&b, &s)| base < b + s && b < base + size);
    // The high shared arena stays above every high private object.
    let high_floor = || {
        let ends = high_private_ends().lock();
        ends.values().copied().max().unwrap_or(0).max(high_shared_floor())
    };
    if let Some(base) = at {
        if base % TILE != 0 || base < SHARED_FLOOR || overlaps(&a, base) {
            return None;
        }
        let end = base.checked_add(size)?;
        let ok = if base >= HIGH_BASE { base >= high_floor() && end <= limit() } else { end <= TILED_TOP };
        if !ok {
            return None;
        }
        a.insert(base, size);
        return Some(base);
    }
    let (top, floor) = if high { (limit(), high_floor()) } else { (GATE_BASE, SHARED_FLOOR) };
    // Anywhere: first outside the window kept for DLLs that ask for their
    // own base there, then (the arena full) in it.
    let keep = (!high).then_some((DLL_WINDOW.0, DLL_WINDOW.1));
    for avoid in [keep, None] {
        let mut top = top;
        loop {
            let Some(base) = top.checked_sub(size).filter(|&b| b >= floor) else { break };
            let taken = a.iter().map(|(&b, &s)| (b, s)).chain(avoid.map(|(lo, hi)| (lo, hi - lo)));
            match taken.filter(|&(b, s)| base < b + s && b < base + size).map(|(b, _)| b).min() {
                Some(b) => top = b,
                None => {
                    a.insert(base, size);
                    return Some(base);
                }
            }
        }
    }
    None
}

/// The shared arena's range kept for Win32 DLLs that ask for their own
/// base: 0x10000000 is the Microsoft linker's default for DLLs, and many
/// are built without relocations (InstallShield's _SETUP.DLL). Each
/// Windows process has its own address space for them; rs2's DLLs share
/// one, so objects placed anywhere go here only when nothing else is
/// free.
pub const DLL_WINDOW: (u32, u32) = (0x1000_0000, 0x1200_0000);

/// Where Windows DLLs' segments go (docs/WIN16.md): selectors below
/// 8000h, as on Windows, where programs compare selectors and instance
/// handles as signed numbers and a DLL's hInstance (its DGROUP selector)
/// is what LoadLibrary returns.
pub const WIN16_DLL_BASE: u32 = 0x0800_0000;
pub const WIN16_DLL_TOP: u32 = 0x1000_0000;

/// Reserve `size` bytes (rounded to 64 KB) for a Windows DLL's segment,
/// from the bottom of its window; the shared arena when that is full.
pub fn reserve_win16(size: u32) -> Option<u32> {
    let size = size.next_multiple_of(TILE);
    let mut a = shared_arena().lock();
    let mut base = WIN16_DLL_BASE;
    while base + size <= WIN16_DLL_TOP {
        match a.iter().find(|&(&b, &s)| base < b + s && b < base + size) {
            Some((&b, &s)) => base = (b + s).next_multiple_of(TILE),
            None => {
                a.insert(base, size);
                return Some(base);
            }
        }
    }
    drop(a);
    reserve_shared(size, None)
}

pub fn release_shared(base: u32) {
    shared_arena().lock().remove(&base);
}

fn shared_overlaps(base: u32, size: u32) -> bool {
    shared_arena().lock().iter().any(|(&b, &s)| base < b + s && b < base + size)
}

pub struct AddressSpace {
    /// Physical address of the PML4.
    pub root: u64,
    /// CPUs that have it loaded (bit n = CPU n), for TLB shootdowns. Shared
    /// with the owning process, which updates it on context switches
    /// without taking the address space lock.
    pub cpus: Arc<core::sync::atomic::AtomicU64>,
    pub ldt: Box<[u64; LDT_ENTRIES]>,
    pub regions: BTreeMap<u32, Region>,
    /// Objects above 4 GB (64-bit processes only, vm64.rs).
    pub high64: BTreeMap<u64, crate::vm64::Region64>,
}

/// Load an address space on this CPU: page tables, LDT, and the CPU mask
/// used for TLB shootdowns. Needs no lock (the context switch path).
/// `root` is the address space's own page-table root, `cr3` what to load
/// (the same, or this CPU's thread-local memory copies of it).
pub fn activate(root: u64, cr3: u64, ldt: u64, cpus: &core::sync::atomic::AtomicU64) {
    cpus.fetch_or(crate::smp::this().bit(), core::sync::atomic::Ordering::SeqCst);
    crate::smp::this().space_root.store(root, core::sync::atomic::Ordering::Relaxed);
    if crate::arch::read_cr3() & paging::ADDR_MASK != cr3 {
        unsafe { crate::arch::write_cr3(cr3) };
    }
    gdt::load_ldt(ldt, LDT_ENTRIES);
}

/// Errors in OS/2 terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmError {
    NoMemory,
    InvalidAddress,
    AccessDenied,
    InvalidParameter,
}

/// The arenas DosQuerySysInfo reports on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arena {
    Private,
    Shared,
    HighPrivate,
    HighShared,
}

impl VmError {
    pub fn code(self) -> u32 {
        match self {
            VmError::NoMemory => 8,          // ERROR_NOT_ENOUGH_MEMORY
            VmError::InvalidAddress => 487,  // ERROR_INVALID_ADDRESS
            VmError::AccessDenied => 5,      // ERROR_ACCESS_DENIED
            VmError::InvalidParameter => 87, // ERROR_INVALID_PARAMETER
        }
    }
}

impl AddressSpace {
    pub fn new() -> Option<Self> {
        let root = paging::new_root()?;
        let ldt: Box<[u64; LDT_ENTRIES]> = unsafe { Box::new_zeroed().assume_init() };
        let mut s = AddressSpace { root, cpus: Arc::new(core::sync::atomic::AtomicU64::new(0)), ldt, regions: BTreeMap::new(), high64: BTreeMap::new() };
        s.map_gate();
        crate::infoseg::attach(&mut s);
        // The running thread's local information segment (mm::tlm), for
        // 16-bit programs too (DosGetInfoSeg's selector): read-only data.
        let lis = crate::mm::tlm::LIS_BASE;
        s.ldt[(lis >> 16) as usize] = seg_descriptor(lis, PAGE - 1, SegKind::Data, pag::READ);
        Some(s)
    }

    fn map_gate(&mut self) {
        let gate = crate::loader::gate::shared();
        self.insert(Region {
            base: GATE_BASE,
            size: GATE_SIZE,
            flags: pag::READ | pag::EXECUTE,
            pages: Vec::new(),
            backing: Backing::Shared(gate),
            seg: SegKind::Code16,
            seg_limit: None,
        });
    }

    /// Make this address space current (CR3 and LDT).
    pub fn activate(&self) {
        activate(self.root, self.root, self.ldt.as_ptr() as u64, &self.cpus);
    }

    /// Region containing `addr`.
    pub fn region(&self, addr: u32) -> Option<&Region> {
        let (_, r) = self.regions.range(..=addr).next_back()?;
        (addr < r.end()).then_some(r)
    }

    pub fn region_mut(&mut self, addr: u32) -> Option<&mut Region> {
        let (_, r) = self.regions.range_mut(..=addr).next_back()?;
        (addr < r.end()).then_some(r)
    }

    /// True if `[base, base+size)` (rounded to 64 KB) is free for private use.
    pub fn is_free(&self, base: u32, size: u32) -> bool {
        self.free_in_private(base, size)
    }

    fn free_in_private(&self, base: u32, size: u32) -> bool {
        let Some(end) = base.checked_add(size.next_multiple_of(TILE)) else { return false };
        // Within one arena: the low one, or the high private one.
        let ok = if base < HIGH_BASE { base >= ARENA_START && end <= TILED_TOP } else { end <= high_private_top() };
        if !ok {
            return false;
        }
        let clash = self.regions.values().any(|r| base < r.reserved_end() && r.base < end);
        !clash && !shared_overlaps(base, size.next_multiple_of(TILE))
    }

    /// Find room for `size` bytes in the private arena.
    pub fn find_private(&self, size: u32) -> Option<u32> {
        let size = size.next_multiple_of(TILE);
        let mut base = ARENA_START;
        while base.checked_add(size)? <= TILED_TOP {
            let end = base + size;
            // Regions are disjoint and sorted: if the last one starting
            // below `end` reaches past `base`, no window starting before
            // its end fits, so continue after it.
            if let Some((_, r)) = self.regions.range(..end).next_back() {
                if r.reserved_end() > base {
                    base = r.reserved_end().next_multiple_of(TILE);
                    continue;
                }
            }
            if !shared_overlaps(base, size) {
                return Some(base);
            }
            base += TILE;
        }
        None
    }

    /// Insert a region and write its LDT descriptors (none above 512 MB).
    pub fn insert(&mut self, mut r: Region) {
        if r.base >= HIGH_BASE {
            r.seg = SegKind::None;
            r.seg_limit = None;
        }
        self.write_descriptors(&r);
        self.regions.insert(r.base, r);
    }

    /// Allocate a private object in the high arena (DosAllocMem with
    /// OBJ_ANY): from 512 MB up, below every high shared object. No LDT
    /// tiles. NoMemory when it does not fit (or there is no high memory).
    pub fn alloc_high(&mut self, size: u32, flags: u32) -> Result<u32, VmError> {
        if size == 0 {
            return Err(VmError::InvalidParameter);
        }
        if !has_high() {
            return Err(VmError::NoMemory);
        }
        let size = size.next_multiple_of(PAGE);
        // Choose and record under the shared arena lock, so a shared
        // reservation made meanwhile cannot take the same range.
        let a = shared_arena().lock();
        let span = size.next_multiple_of(TILE);
        let base = self.first_gap(HIGH_BASE, high_private_top().min(lowest_high_shared(&a)), span).ok_or(VmError::NoMemory)?;
        {
            let mut ends = high_private_ends().lock();
            let e = ends.entry(self.root).or_insert(0);
            *e = (*e).max(base + span);
        }
        drop(a);
        self.insert_high(base, size, flags);
        Ok(base)
    }

    /// Allocate a big stack of a 64-bit program's thread: between
    /// VIRTUALADDRESSLIMIT and 4 GB, where nothing else is (the limit is
    /// for 32-bit programs), else in the high arena.
    pub fn alloc_stack64(&mut self, size: u32, flags: u32) -> Result<u32, VmError> {
        let size = size.next_multiple_of(PAGE);
        match self.first_gap(limit(), LIMIT_MAX_MB << 20, size.next_multiple_of(TILE)) {
            Some(base) => {
                self.insert_high(base, size, flags);
                Ok(base)
            }
            None => self.alloc_high(size, flags),
        }
    }

    /// The first free `span` bytes from `lo` on that end by `ceiling`.
    fn first_gap(&self, lo: u32, ceiling: u32, span: u32) -> Option<u32> {
        let mut base = lo;
        loop {
            let end = base.checked_add(span).filter(|&e| e <= ceiling)?;
            match self.regions.range(..end).next_back() {
                Some((_, r)) if r.reserved_end() > base => base = r.reserved_end().next_multiple_of(TILE),
                _ => return Some(base),
            }
        }
    }

    fn insert_high(&mut self, base: u32, size: u32, flags: u32) {
        let state = if flags & pag::COMMIT != 0 {
            if flags & pag::GUARD != 0 { PageState::Guard } else { PageState::Committed }
        } else {
            PageState::Reserved
        };
        self.insert(Region {
            base,
            size,
            flags,
            pages: vec![state; (size / PAGE) as usize],
            backing: Backing::Private,
            seg: SegKind::None,
            seg_limit: None,
        });
    }

    /// Free address space in one of the arenas, as DosQuerySysInfo's
    /// QSV_MAXPRMEM / QSV_MAXSHMEM / QSV_MAXHPRMEM / QSV_MAXHSHMEM report
    /// it (IBM's kernel adds up the gaps between the objects and the room
    /// up to the arena's boundary): in 64 KB units, for this process.
    pub fn arena_avail(&self, which: Arena) -> u32 {
        let a = shared_arena().lock();
        let (lo, hi, private) = match which {
            Arena::Private => (ARENA_START, TILED_TOP, true),
            Arena::Shared => (SHARED_FLOOR, GATE_BASE, false),
            Arena::HighPrivate if has_high() => (HIGH_BASE, high_private_top().min(lowest_high_shared(&a)), true),
            Arena::HighShared if has_high() => {
                let ends = high_private_ends().lock().values().copied().max().unwrap_or(0);
                (ends.max(high_shared_floor()), limit(), false)
            }
            _ => return 0,
        };
        let mut used: Vec<(u32, u32)> = a.iter().map(|(&b, &s)| (b, b + s)).collect();
        if private {
            used.extend(self.regions.values().map(|r| (r.base, r.reserved_end())));
        }
        drop(a);
        used.sort_unstable();
        let mut free = 0u32;
        let mut at = lo;
        for (b, e) in used {
            if e <= at || b >= hi {
                continue;
            }
            if b > at {
                free += (b - at) & !(TILE - 1);
            }
            at = at.max(e);
        }
        if hi > at {
            free += (hi - at) & !(TILE - 1);
        }
        free
    }

    /// Recompute the end of this space's high private objects after one
    /// went away.
    fn update_high_end(&self) {
        let a = shared_arena().lock();
        let end = self
            .regions
            .range(HIGH_BASE..limit())
            .filter(|(_, r)| matches!(r.backing, Backing::Private) && !a.iter().any(|(&b, &s)| r.base < b + s && b < r.reserved_end()))
            .map(|(_, r)| r.reserved_end())
            .max();
        let mut ends = high_private_ends().lock();
        match end {
            Some(e) => {
                ends.insert(self.root, e);
            }
            None => {
                ends.remove(&self.root);
            }
        }
    }

    fn write_descriptors(&mut self, r: &Region) {
        if r.seg == SegKind::None || r.base >= TILED_TOP {
            return;
        }
        let mut tile = r.base;
        let mut first = true;
        while tile < r.end() {
            let remaining = r.end() - tile;
            let mut limit = remaining.min(TILE) - 1;
            if first {
                if let Some(l) = r.seg_limit {
                    limit = l;
                }
            }
            first = false;
            self.ldt[(tile >> 16) as usize] = seg_descriptor(tile, limit, r.seg, r.flags);
            tile += TILE;
        }
    }

    fn clear_descriptors(&mut self, base: u32, end: u32) {
        let mut tile = base;
        while tile < end && tile < TILED_TOP {
            self.ldt[(tile >> 16) as usize] = 0;
            tile += TILE;
        }
    }

    /// Allocate a private object (DosAllocMem semantics).
    pub fn alloc(&mut self, size: u32, flags: u32, seg: SegKind, at: Option<u32>) -> Result<u32, VmError> {
        if size == 0 {
            return Err(VmError::InvalidParameter);
        }
        let size = size.next_multiple_of(PAGE);
        let base = match at {
            Some(a) => {
                if !self.free_in_private(a, size) {
                    return Err(VmError::InvalidAddress);
                }
                a
            }
            None => self.find_private(size).ok_or(VmError::NoMemory)?,
        };
        if base >= HIGH_BASE {
            let a = shared_arena().lock();
            // A shared reservation made since the check above (another
            // CPU) takes precedence.
            let span = size.next_multiple_of(TILE);
            if a.iter().any(|(&b, &s)| base < b + s && b < base + span) {
                return Err(VmError::InvalidAddress);
            }
            let mut ends = high_private_ends().lock();
            let e = ends.entry(self.root).or_insert(0);
            *e = (*e).max(base + size.next_multiple_of(TILE));
            drop(a);
        }
        let state = if flags & pag::COMMIT != 0 {
            if flags & pag::GUARD != 0 { PageState::Guard } else { PageState::Committed }
        } else {
            PageState::Reserved
        };
        self.insert(Region {
            base,
            size,
            flags,
            pages: vec![state; (size / PAGE) as usize],
            backing: Backing::Private,
            seg,
            seg_limit: None,
        });
        Ok(base)
    }

    /// Allocate per-process instance data for a DLL at the address its
    /// module reserved in the shared arena.
    pub fn alloc_instance(&mut self, base: u32, size: u32, flags: u32, seg: SegKind) -> Result<u32, VmError> {
        let size = size.next_multiple_of(PAGE);
        let end = base + size.next_multiple_of(TILE);
        if self.regions.values().any(|r| base < r.reserved_end() && r.base < end) {
            return Err(VmError::InvalidAddress);
        }
        let state = if flags & pag::COMMIT != 0 { PageState::Committed } else { PageState::Reserved };
        self.insert(Region {
            base,
            size,
            flags,
            pages: vec![state; (size / PAGE) as usize],
            backing: Backing::Private,
            seg,
            seg_limit: None,
        });
        Ok(base)
    }

    /// Map a shared object (it already has an address in the shared arena).
    pub fn map_shared(&mut self, obj: Arc<SharedMem>, flags: u32, seg: SegKind) {
        self.insert(Region {
            base: obj.base,
            size: obj.size,
            flags,
            pages: Vec::new(),
            backing: Backing::Shared(obj),
            seg,
            seg_limit: None,
        });
    }

    /// Release the object starting at `base`.
    pub fn free(&mut self, base: u32) -> Result<(), VmError> {
        let r = self.regions.remove(&base).ok_or(VmError::InvalidAddress)?;
        if r.base >= HIGH_BASE && matches!(r.backing, Backing::Private) {
            self.update_high_end();
        }
        // A debugger's aliases of the pages go first (DBG_N_AliasFree).
        if matches!(r.backing, Backing::Private) {
            crate::api::debug::memory_freed(self.root, r.base, r.base + r.size);
        }
        let mut frames = Vec::new();
        let mut unmapped = false;
        for i in 0..r.size / PAGE {
            let va = (r.base + i * PAGE) as u64;
            if let Some(old) = paging::unmap(self.root, va) {
                unmapped = true;
                if matches!(r.backing, Backing::Private) || old & paging::SW_COW != 0 {
                    frames.push(old & paging::ADDR_MASK);
                }
            }
        }
        // Other CPUs running this process must forget the pages before
        // the frames can be reused.
        if unmapped {
            self.shootdown();
        }
        for f in frames {
            phys::free(f);
        }
        self.clear_descriptors(r.base, r.reserved_end());
        Ok(())
    }

    /// Commit or decommit pages (DosSetMem).
    pub fn set_mem(&mut self, addr: u32, size: u32, flags: u32) -> Result<(), VmError> {
        let root = self.root;
        let r = self.region_mut(addr).ok_or(VmError::InvalidAddress)?;
        let first = (addr - r.base) / PAGE;
        let last = (addr + size - 1 - r.base) / PAGE;
        if r.base + (last + 1) * PAGE > r.base + r.size {
            return Err(VmError::InvalidAddress);
        }
        let mut frames = Vec::new();
        let mut changed = false;
        for i in first..=last {
            let va = (r.base + i * PAGE) as u64;
            if flags & pag::DECOMMIT != 0 {
                r.set_page_state(i as usize, PageState::Reserved);
                if let Some(old) = paging::unmap(root, va) {
                    changed = true;
                    if matches!(r.backing, Backing::Private) || old & paging::SW_COW != 0 {
                        frames.push(old & paging::ADDR_MASK);
                    }
                }
            } else if flags & pag::COMMIT != 0 {
                let st = if flags & pag::GUARD != 0 { PageState::Guard } else { PageState::Committed };
                r.set_page_state(i as usize, st);
            } else if flags & pag::GUARD != 0 && matches!(r.page_state(i as usize), PageState::Committed) {
                // PAG_GUARD on a committed page (no PAG_COMMIT): it stays
                // committed, its first touch raises the guard page
                // exception. A page already mapped keeps its frame but not
                // the user's access until then. Borland's C runtime makes
                // the page below its stack's committed part the guard page
                // so; rs2 ignored it and the stack never grew (Resource
                // Workshop's SYS3175 in PMWIN).
                r.set_page_state(i as usize, PageState::Guard);
                if let Some(old) = paging::entry(root, va) {
                    if old & PRESENT != 0 && old & USER != 0 {
                        paging::set_entry(root, va, old & !USER);
                        changed = true;
                    }
                }
            }
        }
        if flags & (pag::READ | pag::WRITE | pag::EXECUTE) != 0 && flags & pag::DECOMMIT == 0 {
            r.flags = (r.flags & !7) | (flags & 7);
            // Re-protect present pages.
            for i in first..=last {
                let va = (r.base + i * PAGE) as u64;
                if let Some(old) = paging::entry(root, va) {
                    if old & PRESENT != 0 {
                        let mut e = old & !WRITABLE;
                        if flags & pag::WRITE != 0 {
                            e |= WRITABLE;
                        }
                        paging::set_entry(root, va, e);
                        // Only taking access away needs other CPUs' TLBs
                        // flushed.
                        if old & WRITABLE != 0 && e & WRITABLE == 0 {
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.shootdown();
        }
        for f in frames {
            phys::free(f);
        }
        Ok(())
    }

    /// Take the program's access to committed pages away (`on`), or give
    /// it back (a debugger's VirtualProtectEx, PAGE_NOACCESS and back).
    /// A page already mapped keeps its frame, without the user's access.
    pub fn set_no_access(&mut self, addr: u32, size: u32, on: bool) -> Result<(), VmError> {
        let root = self.root;
        let mut changed = false;
        let mut va = addr & !(PAGE - 1);
        let end = addr.checked_add(size.max(1)).ok_or(VmError::InvalidAddress)?;
        while va < end {
            let r = self.region_mut(va).ok_or(VmError::InvalidAddress)?;
            let i = ((va - r.base) / PAGE) as usize;
            match (r.page_state(i), on) {
                (PageState::Committed, true) => r.set_page_state(i, PageState::NoAccess),
                (PageState::NoAccess, false) => r.set_page_state(i, PageState::Committed),
                (PageState::Reserved, _) => return Err(VmError::InvalidAddress),
                _ => {}
            }
            if let Some(e) = paging::entry(root, va as u64) {
                if e & PRESENT != 0 {
                    let want = if on { e & !USER } else { e | USER };
                    if want != e {
                        paging::set_entry(root, va as u64, want);
                        changed |= on;
                    }
                }
            }
            va = match va.checked_add(PAGE) {
                Some(v) => v,
                None => break,
            };
        }
        if changed {
            self.shootdown();
        }
        Ok(())
    }

    /// Flush the TLBs of the other CPUs that have this space loaded.
    pub(crate) fn shootdown(&self) {
        // The page-table stores before must be visible before the mask is
        // read (a CPU joining sets its bit, then loads CR3 and walks the
        // tables): a full fence, which a SeqCst load alone is not on x86.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let mask = self.cpus.load(core::sync::atomic::Ordering::SeqCst);
        if mask & !crate::smp::this().bit() != 0 {
            crate::smp::tlb_shootdown(mask);
        }
    }

    /// Bring the page containing `addr` in. `write` requests write access.
    /// Returns the result for the fault handler.
    pub fn fault_in(&mut self, addr: u32, write: bool) -> Fault {
        let root = self.root;
        let Some(r) = self.region_mut(addr) else { return Fault::Invalid };
        let i = ((addr - r.base) / PAGE) as usize;
        let va = (r.base + i as u32 * PAGE) as u64;
        match r.page_state(i) {
            PageState::Reserved => return Fault::Invalid,
            PageState::Guard => {
                r.set_page_state(i, PageState::Committed);
                // A mapped page made a guard page (set_mem) gets the
                // user's access back.
                if let Some(e) = paging::entry(root, va) {
                    if e & PRESENT != 0 && e & USER == 0 {
                        paging::set_entry(root, va, e | USER);
                    }
                }
                return Fault::Guard;
            }
            PageState::NoAccess => return Fault::Protection,
            PageState::Committed => {}
        }
        if write && r.flags & pag::WRITE == 0 {
            return Fault::Protection;
        }
        if r.flags & (pag::READ | pag::WRITE | pag::EXECUTE) == 0 {
            return Fault::Protection;
        }
        if let Some(e) = paging::entry(root, va) {
            if e & PRESENT != 0 {
                // Present but faulted: a protection problem.
                return if write && e & WRITABLE == 0 { Fault::Protection } else { Fault::Resolved };
            }
        }
        let frame = match &r.backing {
            Backing::Private => phys::alloc_user(),
            Backing::Shared(s) => s.frame(i),
        };
        let Some(frame) = frame else { return Fault::NoMemory };
        let mut flags = USER;
        if r.flags & pag::WRITE != 0 {
            flags |= WRITABLE;
        }
        if !paging::map(root, va, frame, flags) {
            return Fault::NoMemory;
        }
        Fault::Resolved
    }

    /// A guard page at `page` was committed: the page below it, if it is
    /// in the same allocation and not committed, becomes the guard page,
    /// as the default action for a guard page exception does (a stack
    /// grows down so). Without this a guard page the kernel touched for a
    /// program (an API writing into its stack) left uncommitted pages
    /// below it with no guard: Borland's C runtime decommits its stack and
    /// grows it by its guard page (Resource Workshop ended in SYS3175).
    pub fn guard_below(&mut self, page: u32) {
        let Some(below) = page.checked_sub(PAGE) else { return };
        let Some(r) = self.region_mut(below) else { return };
        if below < r.base {
            return;
        }
        let i = ((below - r.base) / PAGE) as usize;
        if matches!(r.page_state(i), PageState::Reserved) {
            r.set_page_state(i, PageState::Guard);
        }
    }

    /// Check that `[addr, addr+len)` is accessible and fault it in, so the
    /// kernel can then touch it directly.
    pub fn check(&mut self, addr: u32, len: u32, write: bool) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = addr.checked_add(len) else { return false };
        let mut p = addr & !(PAGE - 1);
        while p < end {
            match self.fault_in(p, write) {
                Fault::Resolved => {}
                // Kernel touching a guard page commits it silently; the
                // guard moves down.
                Fault::Guard => {
                    if crate::api::tracing() {
                        crate::trace!("    guard page {p:x} touched by the kernel");
                    }
                    self.guard_below(p);
                    if self.fault_in(p, write) != Fault::Resolved {
                        return false;
                    }
                }
                _ => return false,
            }
            p += PAGE;
        }
        true
    }

    /// Copy bytes into user memory (already-validated or not).
    pub fn write_bytes(&mut self, addr: u32, data: &[u8]) -> bool {
        if !self.check(addr, data.len() as u32, true) {
            return false;
        }
        crate::api::debug::kernel_access(self.root, addr, data.len() as u32, true);
        self.copy_in(addr, data)
    }

    /// A debugger's write (DosDebug): committed pages, whatever their
    /// protection (breakpoints go into code).
    pub fn debug_write(&mut self, addr: u32, data: &[u8]) -> bool {
        // (Into a system DLL's code: this process's copy of it.)
        self.patch_code(addr, data.len() as u32, None);
        self.check(addr, data.len() as u32, false) && self.copy_in(addr, data)
    }

    /// The pages [addr, addr + size) of a DLL's shared code become this
    /// process's own, for it to patch (Windows' copy on write: Detours
    /// puts jumps into KERNEL32's functions), and may be written (`write`)
    /// or not. False if it is not such code.
    pub fn patch_code(&mut self, addr: u32, size: u32, write: Option<bool>) -> bool {
        let root = self.root;
        let Some(r) = self.region(addr) else { return false };
        let code = match &r.backing {
            Backing::Shared(s) => !s.device && s.name.is_none() && r.flags & (pag::EXECUTE | pag::WRITE) == pag::EXECUTE,
            _ => false,
        };
        let first = addr & !(PAGE - 1);
        let Some(end) = addr.checked_add(size.max(1)).filter(|&e| code && e <= r.end()) else { return false };
        if !self.populate(first, end - first) {
            return false;
        }
        for va in (first..end).step_by(PAGE as usize).map(|v| v as u64) {
            let Some(old) = paging::entry(root, va) else { return false };
            let mut e = old;
            if old & paging::SW_COW == 0 {
                if write == Some(false) {
                    continue;
                }
                let Some(new) = phys::alloc_user() else { return false };
                unsafe { core::ptr::copy_nonoverlapping(phys::phys_to_virt(old & paging::ADDR_MASK) as *const u8, phys::phys_to_virt(new), PAGE as usize) };
                e = old & !paging::ADDR_MASK | new | paging::SW_COW;
            }
            match write {
                Some(true) => e |= WRITABLE,
                Some(false) => e &= !WRITABLE,
                None => {}
            }
            paging::set_entry(root, va, e);
        }
        self.shootdown();
        true
    }

    /// Copy into pages that are present.
    fn copy_in(&mut self, addr: u32, data: &[u8]) -> bool {
        // The pages may be read-only for the user (loader writes): go through
        // the physical frames.
        let mut done = 0usize;
        while done < data.len() {
            let va = addr as u64 + done as u64;
            let Some(pa) = paging::translate(self.root, va) else { return false };
            let n = (PAGE as usize - (va as usize & 0xfff)).min(data.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys::phys_to_virt(pa), n) };
            done += n;
        }
        true
    }

    /// Kernel-privileged write (loader): commits the pages and ignores the
    /// user protection.
    pub fn poke_bytes(&mut self, addr: u32, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let first = addr & !(PAGE - 1);
        let end = addr + data.len() as u32;
        let mut p = first;
        while p < end {
            let Some(r) = self.region(p) else { return false };
            let run_end = r.end().min(end);
            let base = p;
            if !self.populate(base, run_end - base) {
                return false;
            }
            p = run_end.next_multiple_of(PAGE);
        }
        let mut done = 0usize;
        while done < data.len() {
            let va = addr as u64 + done as u64;
            let Some(pa) = paging::translate(self.root, va) else { return false };
            let n = (PAGE as usize - (va as usize & 0xfff)).min(data.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys::phys_to_virt(pa), n) };
            done += n;
        }
        true
    }

    pub fn read_bytes(&mut self, addr: u32, out: &mut [u8]) -> bool {
        if !self.check(addr, out.len() as u32, false) {
            return false;
        }
        crate::api::debug::kernel_access(self.root, addr, out.len() as u32, false);
        let mut done = 0usize;
        while done < out.len() {
            let va = addr as u64 + done as u64;
            let Some(pa) = paging::translate(self.root, va) else { return false };
            let n = (PAGE as usize - (va as usize & 0xfff)).min(out.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(phys::phys_to_virt(pa), out[done..].as_mut_ptr(), n) };
            done += n;
        }
        true
    }

    /// Commit and fault in every page of a region with write access for the
    /// loader, regardless of user protection.
    pub fn populate(&mut self, base: u32, size: u32) -> bool {
        let root = self.root;
        let Some(r) = self.region_mut(base) else { return false };
        let first = ((base - r.base) / PAGE) as usize;
        let n = size.div_ceil(PAGE) as usize;
        for i in first..first + n {
            if r.page_state(i) == PageState::Reserved {
                r.set_page_state(i, PageState::Committed);
            }
            let va = (r.base + i as u32 * PAGE) as u64;
            if paging::translate(root, va).is_some() {
                continue;
            }
            let frame = match &r.backing {
                Backing::Private => phys::alloc_user(),
                Backing::Shared(s) => s.frame(i),
            };
            let Some(frame) = frame else { return false };
            let mut flags = USER;
            if r.flags & pag::WRITE != 0 {
                flags |= WRITABLE;
            }
            if !paging::map(root, va, frame, flags) {
                return false;
            }
        }
        true
    }

    /// Grow a private object in place (within its 64 KB reservation or into
    /// free address space after it).
    pub fn resize(&mut self, base: u32, new_size: u32) -> Result<(), VmError> {
        let new_size = new_size.next_multiple_of(PAGE);
        let (old_size, old_resv) = {
            let r = self.regions.get(&base).ok_or(VmError::InvalidAddress)?;
            (r.size, r.reserved_end())
        };
        if new_size <= old_size {
            return Ok(());
        }
        let new_end = (base + new_size).next_multiple_of(TILE);
        if new_end > old_resv && !self.is_free(old_resv, new_end - old_resv) {
            return Err(VmError::NoMemory);
        }
        let r = self.regions.get_mut(&base).unwrap();
        if !matches!(r.backing, Backing::Private) {
            return Err(VmError::AccessDenied);
        }
        r.size = new_size;
        r.pages.resize((new_size / PAGE) as usize, PageState::Committed);
        let r = r.clone();
        self.write_descriptors(&r);
        Ok(())
    }

    /// DosQueryMem: size of the run of pages starting at `addr` (up to
    /// `max` bytes) that share attributes, and those attributes.
    pub fn query(&self, addr: u32, max: u32) -> Option<(u32, u32)> {
        let addr = addr & !(PAGE - 1);
        let Some(r) = self.region(addr) else {
            // Free memory: report up to the next region, within the arena
            // (the low one ends at 512 MB, the high one at the limit;
            // above it are only 64-bit programs' stacks).
            let arena_end = if addr < HIGH_BASE { TILED_TOP } else { limit() };
            if addr >= arena_end {
                return None;
            }
            let next = self.regions.range(addr..).next().map_or(arena_end, |(&b, _)| b.min(arena_end));
            return Some(((next - addr).min(max.max(PAGE)), pag::FREE));
        };
        let first = ((addr - r.base) / PAGE) as usize;
        let st = r.page_state(first);
        let mut n = 1;
        let total = (r.size / PAGE) as usize;
        while first + n < total && r.page_state(first + n) == st && (n as u32 + 1) * PAGE <= max {
            n += 1;
        }
        let mut flags = r.flags & (pag::READ | pag::WRITE | pag::EXECUTE);
        match st {
            PageState::Committed => flags |= pag::COMMIT,
            PageState::Guard => flags |= pag::COMMIT | pag::GUARD,
            PageState::NoAccess => flags = pag::COMMIT,
            PageState::Reserved => {}
        }
        if matches!(r.backing, Backing::Shared(_)) {
            flags |= pag::SHARED;
        }
        if addr == r.base {
            flags |= pag::BASE;
        }
        Some((n as u32 * PAGE, flags))
    }

    /// Create an alias selector for `base` (DosCreateCSAlias and friends):
    /// an otherwise unused tile whose LDT entry describes other memory.
    pub fn alias(&mut self, base: u32, limit: u32, kind: SegKind) -> Result<u16, VmError> {
        let tile = self.find_private(TILE).ok_or(VmError::NoMemory)?;
        self.alias_at(tile, base, limit, kind)
    }

    /// An alias selector on the free tile `tile`.
    pub fn alias_at(&mut self, tile: u32, base: u32, limit: u32, kind: SegKind) -> Result<u16, VmError> {
        if self.region(tile).is_some() {
            return Err(VmError::InvalidAddress);
        }
        self.insert(Region {
            base: tile,
            size: PAGE,
            flags: pag::READ | pag::EXECUTE,
            pages: vec![PageState::Reserved; 1],
            backing: Backing::Private,
            seg: SegKind::None,
            seg_limit: None,
        });
        self.ldt[(tile >> 16) as usize] = seg_descriptor(base, limit.min(0xffff), kind, pag::READ);
        Ok(tile_selector(tile))
    }

    /// Change the limit of one tile's descriptor (huge segments).
    pub fn set_tile_limit(&mut self, addr: u32, limit: u32) {
        let Some(r) = self.region(addr) else { return };
        let (kind, flags) = (r.seg, r.flags);
        if kind == SegKind::None || addr >= TILED_TOP {
            return;
        }
        let tile = addr & !(TILE - 1);
        self.ldt[(tile >> 16) as usize] = seg_descriptor(tile, limit, kind, flags);
    }

    /// Change a 16-bit segment's size (DosReallocSeg).
    pub fn set_seg_limit(&mut self, base: u32, limit: u32) {
        if let Some(r) = self.regions.get_mut(&base) {
            r.seg_limit = Some(limit);
            let r = r.clone();
            self.write_descriptors(&r);
        }
    }

    /// Descriptor table entry for a selector (LDT or GDT).
    pub fn descriptor(&self, sel: u16) -> u64 {
        let idx = (sel >> 3) as usize;
        if sel & 4 != 0 { self.ldt[idx] } else { gdt::entry(idx) }
    }

    /// Linear address of `sel:off`, or None for an invalid selector.
    pub fn linear(&self, sel: u16, off: u32) -> Option<u32> {
        if sel < 4 {
            return None;
        }
        let d = self.descriptor(sel);
        if d & (1 << 47) == 0 {
            return None;
        }
        Some(desc_base(d).wrapping_add(off))
    }
}

/// Map `len` bytes at `addr` of `src` into `dst` (DosDebug's
/// DBG_C_MapROAlias/MapRWAlias): the alias shares the frames of `src`'s
/// pages. Returns the address of `addr`'s byte in `dst`.
pub fn alias(src: &SpinLock<AddressSpace>, dst: &SpinLock<AddressSpace>, addr: u32, len: u32, write: bool) -> Result<u32, u32> {
    if len == 0 {
        return Err(87);
    }
    let first = addr & !(PAGE - 1);
    let end = addr.checked_add(len).ok_or(87u32)?.next_multiple_of(PAGE);
    let frames: Vec<u64> = {
        let mut s = src.lock();
        if !s.check(first, end - first, write) {
            return Err(487);
        }
        let mut v = Vec::new();
        let mut p = first;
        while p < end {
            let Some(pa) = paging::translate(s.root, p as u64) else { return Err(487) };
            v.push(pa & paging::ADDR_MASK);
            p += PAGE;
        }
        v
    };
    let size = end - first;
    let flags = pag::READ | pag::COMMIT | if write { pag::WRITE } else { 0 };
    let mut d = dst.lock();
    let base = d.find_private(size).ok_or(8u32)?;
    let n = frames.len();
    // Device-style frames: the alias never frees them.
    let obj = Arc::new(SharedMem {
        base,
        size,
        name: None,
        flags,
        frames: SpinLock::new(frames),
        pages: SpinLock::new(vec![PageState::Committed; n]),
        device: true,
    });
    d.insert(Region {
        base,
        size,
        flags,
        pages: Vec::new(),
        backing: Backing::Shared(obj),
        seg: SegKind::Data,
        seg_limit: None,
    });
    Ok(base + (addr - first))
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        // Never free the tables we are running on.
        if paging::current_root() == self.root {
            crate::smp::this().space_root.store(0, core::sync::atomic::Ordering::Relaxed);
            unsafe { crate::arch::write_cr3(paging::kernel_root()) };
        }
        // Another CPU may still be switching away from the last thread of
        // the process (it clears its bit once CR3 has moved on).
        let me = crate::smp::this().bit();
        let start = crate::arch::rdtsc();
        let mut warned = false;
        while self.cpus.load(core::sync::atomic::Ordering::Acquire) & !me != 0 {
            core::hint::spin_loop();
            crate::smp::service_tlb();
            if !warned && crate::arch::rdtsc().wrapping_sub(start) > 20_000_000_000 {
                warned = true;
                crate::log::print_unlocked(format_args!("[vm: address space still loaded on another CPU]\n"));
            }
        }
        let bases: Vec<u32> = self.regions.keys().copied().collect();
        for b in bases {
            let _ = self.free(b);
        }
        self.free_all64();
        high_private_ends().lock().remove(&self.root);
        paging::free_user_tables(self.root);
        phys::free(self.root);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    Resolved,
    Guard,
    Invalid,
    Protection,
    NoMemory,
}

pub fn desc_base(d: u64) -> u32 {
    (((d >> 16) & 0xff_ffff) | ((d >> 56) & 0xff) << 24) as u32
}

pub fn desc_limit(d: u64) -> u32 {
    let l = ((d & 0xffff) | ((d >> 48) & 0xf) << 16) as u32;
    if d & (1 << 55) != 0 { l << 12 | 0xfff } else { l }
}

/// True if the descriptor is a 32-bit (B/D set) segment.
pub fn desc_big(d: u64) -> bool {
    d & (1 << 54) != 0
}

/// Build a user descriptor for a tile.
pub fn seg_descriptor(base: u32, limit: u32, kind: SegKind, flags: u32) -> u64 {
    use access::*;
    let a = PRESENT | DPL3 | CODE_DATA | ACCESSED;
    let (a, f) = match kind {
        SegKind::None => return 0,
        SegKind::Data => {
            let w = if flags & pag::WRITE != 0 { WRITABLE } else { 0 };
            (a | w, 0)
        }
        SegKind::Code16 => (a | CODE | READABLE, 0),
        SegKind::Code32 => (a | CODE | READABLE, gdt::flags::BIG),
    };
    descriptor(base, limit, a, f)
}

/// The tiled selector for a linear address in the compatibility region;
/// 0 (no selector) above it, where nothing is tiled.
pub fn tile_selector(addr: u32) -> u16 {
    if addr >= TILED_TOP {
        return 0;
    }
    ((addr >> 13) | 7) as u16
}

/// Flat address of a tiled 16:16 pointer.
pub fn tiled_flat(sel: u16, off: u16) -> u32 {
    ((sel as u32 >> 3) << 16) | off as u32
}
