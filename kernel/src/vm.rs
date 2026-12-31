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
//! limit       VIRTUALADDRESSLIMIT (default 1 GB): above it only big stacks and
//!             big blocks of 64-bit programs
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

/// The private objects in the low shared arena's range, (base, page-table
/// root) to end, of every address space: private memory growing up from
/// the bottom gets there, and a shared object or DLL must be at an address
/// free in every process. Taken after the shared arena lock, never before.
fn low_private() -> &'static SpinLock<BTreeMap<(u32, u64), u32>> {
    static LOW: SpinLock<BTreeMap<(u32, u64), u32>> = SpinLock::new(BTreeMap::new());
    &LOW
}

/// Their ranges (base, size), those of one address space if `root` is not 0.
fn low_taken(root: u64) -> Vec<(u32, u32)> {
    low_private().lock().iter().filter(|(k, _)| root == 0 || k.1 == root).map(|(&(b, _), &e)| (b, e - b)).collect()
}

/// The highest start in `lo..top` for `span` free bytes, none of them in
/// the `taken` ranges (base, size).
fn highest_gap(mut taken: Vec<(u32, u32)>, lo: u32, mut top: u32, span: u32) -> Option<u32> {
    // By their ends, from the top: once one ends below the place, so do
    // the rest. (They may overlap.)
    taken.sort_unstable_by_key(|t| core::cmp::Reverse(t.0 + t.1));
    for (b, s) in taken {
        if top.checked_sub(span)? >= b + s {
            break;
        }
        top = top.min(b);
    }
    top.checked_sub(span).filter(|&b| b >= lo)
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
    /// rs2's own: the object is never swapped out (swap.rs). Something
    /// knows its frames, or touches it where it cannot wait.
    pub const FIXED: u32 = 0x8000_0000;
    /// rs2's own: a DLL's data of this process (alloc_instance).
    pub const INSTANCE: u32 = 0x4000_0000;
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
    /// Its address is reserved in the shared arena (not: a program's code
    /// shared by its instances, at an address of each process's own).
    pub arena: bool,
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
            arena: true,
        })
    }

    /// [`SharedMem::new`] for a size a program chose. None: not enough
    /// memory for the lists of its pages.
    pub fn try_new(base: u32, size: u32, flags: u32, name: Option<alloc::string::String>) -> Option<Arc<Self>> {
        let n = (size / PAGE) as usize;
        let mut frames = Vec::new();
        frames.try_reserve_exact(n).ok()?;
        frames.resize(n, 0);
        let pages = page_states(PageState::Reserved, size).ok()?;
        Some(Arc::new(SharedMem { base, size, name, flags, frames: SpinLock::new(frames), pages: SpinLock::new(pages), device: false, arena: true }))
    }

    /// An object with the contents `img` (whole pages), all committed. The
    /// memory of a large one becomes the object's. None: not enough memory.
    pub fn filled(base: u32, size: u32, flags: u32, img: Vec<u8>) -> Option<Arc<Self>> {
        let sm = Self::new(base, size, flags, None);
        match crate::mm::heap::into_frames(img, (size / PAGE) as usize) {
            Ok(f) => *sm.frames.lock() = f,
            Err(img) => {
                for (i, page) in img.chunks(PAGE as usize).take((size / PAGE) as usize).enumerate() {
                    let fr = sm.frame_or_wait(i)?;
                    unsafe { core::ptr::copy_nonoverlapping(page.as_ptr(), phys::phys_to_virt(fr), page.len()) };
                }
            }
        }
        sm.pages.lock().fill(PageState::Committed);
        Some(sm)
    }

    /// [`SharedMem::frame`] for a caller who may sleep: when memory is
    /// short, after others' idle pages went to the swap file.
    pub fn frame_or_wait(&self, i: usize) -> Option<u64> {
        for _ in 0..3 {
            if let Some(f) = self.frame(i) {
                return Some(f);
            }
            if !crate::swap::make_room_if_possible(1 << 20) {
                break;
            }
        }
        self.frame(i)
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
            arena: true,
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
        if !self.device && self.arena {
            shared_arena().lock().remove(&self.base);
        }
    }
}

#[derive(Clone)]
pub enum Backing {
    Private,
    Shared(Arc<SharedMem>),
}

/// The access bits of `Region::flags`.
const ACCESS: u32 = pag::READ | pag::WRITE | pag::EXECUTE;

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
    /// The access (`pag::READ | WRITE | EXECUTE`) of each page once they
    /// differ (DosSetMem of some of them); empty: `flags`' for all.
    access: Vec<u8>,
    /// What private pages have when they are first touched, then zeros (a
    /// DLL's instance data): a process holds only the pages it uses.
    contents: Option<Arc<Vec<u8>>>,
}

impl Region {
    /// The access page `i` has.
    pub fn access(&self, i: usize) -> u32 {
        self.access.get(i).map_or(self.flags & ACCESS, |&a| a as u32)
    }

    /// Give pages `first..=last` the access `to`. `flags` has PAG_WRITE from
    /// then on if one of them may be written: what `common` goes by.
    fn set_access(&mut self, first: usize, last: usize, to: u32) -> Result<(), VmError> {
        let n = (self.size / PAGE) as usize;
        if first == 0 && last + 1 == n {
            self.access = Vec::new();
            self.flags = self.flags & !ACCESS | to;
            return Ok(());
        }
        if self.access.is_empty() {
            if self.flags & ACCESS == to {
                return Ok(());
            }
            self.access.try_reserve_exact(n).map_err(|_| VmError::NoMemory)?;
        }
        // (Pages the object got since have the object's.)
        self.access.resize(n, (self.flags & ACCESS) as u8);
        self.access[first..=last].fill(to as u8);
        self.flags |= to & pag::WRITE;
        Ok(())
    }

    pub fn end(&self) -> u32 {
        self.base + self.size
    }

    pub fn reserved_end(&self) -> u32 {
        (self.base + self.size).next_multiple_of(TILE)
    }

    /// Committed pages of private memory.
    pub fn committed(&self) -> usize {
        self.pages.iter().filter(|p| **p != PageState::Reserved).count()
    }

    /// What every process that maps it has in common and none may write: a
    /// DLL's or a program's code and constant data, the kernel's own pages.
    /// Not memory the programs share by themselves.
    fn common(&self) -> bool {
        self.image() && self.flags & pag::WRITE == 0
    }

    /// The same, or once was: this process has made its view writable (its
    /// pages are copies), but the object behind it is still everyone's.
    fn image(&self) -> bool {
        match &self.backing {
            Backing::Shared(s) => !s.device && s.name.is_none() && s.flags & (pag::OBJ_GIVEABLE | pag::OBJ_GETTABLE) == 0,
            Backing::Private => false,
        }
    }

    /// A frame for private page `i`, touched for the first time.
    fn fresh(&self, i: usize) -> Option<u64> {
        let at = i * PAGE as usize;
        let Some(c) = self.contents.as_ref().and_then(|c| c.get(at..)).filter(|c| !c.is_empty()) else { return phys::alloc_user() };
        let c = &c[..c.len().min(PAGE as usize)];
        let frame = phys::alloc_user_unzeroed()?;
        let page = phys::phys_to_virt(frame);
        unsafe {
            core::ptr::copy_nonoverlapping(c.as_ptr(), page, c.len());
            page.add(c.len()).write_bytes(0, PAGE as usize - c.len());
        }
        Some(frame)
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
    let mut found = None;
    for (window, others) in PLACES {
        let base = highest_gap(low_ranges(&a, window, others), SHARED_FLOOR, GATE_BASE, span);
        if base.is_some() {
            found = base;
            break;
        }
    }
    let delta = found?.wrapping_sub(lo);
    for &(b, s) in objs {
        a.insert(b.wrapping_add(delta), s.max(1).next_multiple_of(TILE));
    }
    Some(delta)
}

/// Where a shared object may go in the low arena, tried in this order: with
/// the window for DLLs that ask for their own base kept free, and other
/// processes' private objects. (The arena full, these may be in the way
/// when such a process wants the DLL too: attach() then refuses it.)
const PLACES: [(bool, bool); 3] = [(true, true), (false, true), (false, false)];

/// What is taken there: the reservations and this process's private
/// objects, the window's range and the other processes' objects if so.
fn low_ranges(a: &BTreeMap<u32, u32>, window: bool, others: bool) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = a.iter().map(|(&b, &s)| (b, s)).collect();
    if window {
        v.push((DLL_WINDOW.0, DLL_WINDOW.1 - DLL_WINDOW.0));
    }
    let root = crate::smp::this().space_root.load(core::sync::atomic::Ordering::Relaxed);
    if others || root != 0 {
        v.extend(low_taken(if others { 0 } else { root }));
    }
    v
}

fn reserve_shared_in(size: u32, at: Option<u32>, high: bool) -> Option<u32> {
    // (A size that wraps to 0 overlaps nothing: it would take the place of
    // somebody's reservation.)
    let size = size.checked_next_multiple_of(TILE).filter(|&s| s != 0)?;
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
        // (This process's own memory there.)
        let root = crate::smp::this().space_root.load(core::sync::atomic::Ordering::Relaxed);
        if root != 0 && low_taken(root).iter().any(|&(b, s)| base < b + s && b < end) {
            return None;
        }
        let ok = if base >= HIGH_BASE { base >= high_floor() && end <= limit() } else { end <= TILED_TOP };
        if !ok {
            return None;
        }
        a.insert(base, size);
        return Some(base);
    }
    // Anywhere, from the top.
    let base = if high {
        highest_gap(a.iter().map(|(&b, &s)| (b, s)).collect(), high_floor(), limit(), size)
    } else {
        PLACES.iter().find_map(|&(window, others)| highest_gap(low_ranges(&a, window, others), SHARED_FLOOR, GATE_BASE, size))
    }?;
    a.insert(base, size);
    Some(base)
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
    let size = size.checked_next_multiple_of(TILE).filter(|&s| s <= WIN16_DLL_TOP - WIN16_DLL_BASE)?;
    let mut a = shared_arena().lock();
    let taken = low_ranges(&a, false, true);
    let mut base = WIN16_DLL_BASE;
    while base + size <= WIN16_DLL_TOP {
        match taken.iter().find(|&&(b, s)| base < b + s && b < base + size) {
            Some(&(b, s)) => base = (b + s).next_multiple_of(TILE),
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

/// Free address space in the low shared arena, which every 32-bit
/// program's private memory shares.
pub fn shared_avail() -> u32 {
    let a = shared_arena().lock();
    let used: u32 = a.range(SHARED_FLOOR..GATE_BASE).map(|(_, &s)| s).sum();
    GATE_BASE - SHARED_FLOOR - used
}

fn shared_overlaps(base: u32, size: u32) -> bool {
    shared_arena().lock().iter().any(|(&b, &s)| base < b + s && b < base + size)
}

/// An object's size in whole pages; one so big that its tiles would wrap
/// around the address space does not fit anywhere.
fn whole_pages(size: u32) -> Result<u32, VmError> {
    size.checked_next_multiple_of(TILE).map(|_| size.next_multiple_of(PAGE)).ok_or(VmError::NoMemory)
}

/// The states of a new object's pages (a program's size: no memory for
/// them is its error).
fn page_states(state: PageState, size: u32) -> Result<Vec<PageState>, VmError> {
    let n = (size / PAGE) as usize;
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| VmError::NoMemory)?;
    v.resize(n, state);
    Ok(v)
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
    /// The lock this is in (its address; 0: none yet), which is let go while
    /// a page comes back from the swap file.
    home: usize,
    /// The access now made must not wait (a fault in the kernel with
    /// interrupts off).
    pub no_wait: bool,
    /// Nothing of it goes to the swap file: a driver process, which
    /// bringing a page back in might have to wait for (drvproc.rs).
    pub pinned: bool,
    /// DosAliasMem's aliases: (alias, first, end of what it shows). They use
    /// the pages' frames without owning them, so they go when those do.
    aliases: Vec<(u32, u32, u32)>,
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
        let mut s = AddressSpace { root, cpus: Arc::new(core::sync::atomic::AtomicU64::new(0)), ldt, regions: BTreeMap::new(), high64: BTreeMap::new(), home: 0, no_wait: false, pinned: false, aliases: Vec::new() };
        s.map_gate();
        crate::infoseg::attach(&mut s);
        // The running thread's local information segment (mm::tlm), for
        // 16-bit programs too (DosGetInfoSeg's selector): read-only data.
        let lis = crate::mm::tlm::LIS_BASE;
        s.ldt[(lis >> 16) as usize] = seg_descriptor(lis, PAGE - 1, SegKind::Data, pag::READ);
        Some(s)
    }

    /// An address space with nothing of OS/2 in it: a Linux process's,
    /// whose user half linux::mm looks after (it empties it again).
    pub fn bare() -> Option<Self> {
        let root = paging::new_root()?;
        let ldt: Box<[u64; LDT_ENTRIES]> = unsafe { Box::new_zeroed().assume_init() };
        Some(AddressSpace { root, cpus: Arc::new(core::sync::atomic::AtomicU64::new(0)), ldt, regions: BTreeMap::new(), high64: BTreeMap::new(), home: 0, no_wait: false, pinned: false, aliases: Vec::new() })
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
            access: Vec::new(),
            contents: None,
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
        let Some(end) = size.checked_next_multiple_of(TILE).and_then(|s| base.checked_add(s)) else { return false };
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
        self.find_private_below(size, TILED_TOP)
    }

    fn find_private_below(&self, size: u32, top: u32) -> Option<u32> {
        let size = size.checked_next_multiple_of(TILE)?;
        let mut base = ARENA_START;
        while base.checked_add(size)? <= top {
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
        if matches!(r.backing, Backing::Private) && r.base < HIGH_BASE && r.reserved_end() > SHARED_FLOOR {
            low_private().lock().insert((r.base, self.root), r.reserved_end());
        }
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
        let size = whole_pages(size)?;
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
        self.insert_high(base, size, flags)?;
        Ok(base)
    }

    /// Allocate a big stack of a 64-bit program's thread: between
    /// VIRTUALADDRESSLIMIT and 4 GB, where nothing else is (the limit is
    /// for 32-bit programs), else in the high arena.
    pub fn alloc_stack64(&mut self, size: u32, flags: u32) -> Result<u32, VmError> {
        self.alloc_above(size, flags).or_else(|_| self.alloc_high(size, flags))
    }

    /// Allocate between VIRTUALADDRESSLIMIT and 4 GB.
    pub fn alloc_above(&mut self, size: u32, flags: u32) -> Result<u32, VmError> {
        let size = whole_pages(size)?;
        let span = size.checked_next_multiple_of(TILE).ok_or(VmError::NoMemory)?;
        let base = self.first_gap(limit(), LIMIT_MAX_MB << 20, span).ok_or(VmError::NoMemory)?;
        self.insert_high(base, size, flags)?;
        Ok(base)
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

    fn insert_high(&mut self, base: u32, size: u32, flags: u32) -> Result<(), VmError> {
        let state = if flags & pag::COMMIT != 0 {
            if flags & pag::GUARD != 0 { PageState::Guard } else { PageState::Committed }
        } else {
            PageState::Reserved
        };
        self.insert(Region {
            base,
            size,
            flags,
            pages: page_states(state, size)?,
            backing: Backing::Private,
            seg: SegKind::None,
            seg_limit: None,
            access: Vec::new(),
            contents: None,
        });
        Ok(())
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
        let size = whole_pages(size)?;
        let base = match at {
            Some(a) => {
                if !self.free_in_private(a, size) {
                    return Err(VmError::InvalidAddress);
                }
                a
            }
            None => self.find_private(size).ok_or(VmError::NoMemory)?,
        };
        let pages = page_states(
            match flags & (pag::COMMIT | pag::GUARD) {
                f if f & pag::COMMIT == 0 => PageState::Reserved,
                f if f & pag::GUARD != 0 => PageState::Guard,
                _ => PageState::Committed,
            },
            size,
        )?;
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
        } else if base + size > SHARED_FLOOR {
            // The same below: from here on reservations keep clear of it.
            let a = shared_arena().lock();
            let end = base + size.next_multiple_of(TILE);
            if a.iter().any(|(&b, &s)| base < b + s && b < end) {
                drop(a);
                return if at.is_some() { Err(VmError::InvalidAddress) } else { self.alloc(size, flags, seg, None) };
            }
            low_private().lock().insert((base, self.root), end);
        }
        self.insert(Region {
            base,
            size,
            flags,
            pages,
            backing: Backing::Private,
            seg,
            seg_limit: None,
            access: Vec::new(),
            contents: None,
        });
        Ok(base)
    }

    /// Memory for a 64-bit program that did not say where (DosAllocMem
    /// without OBJ_ANY): with tiles while the lower half of the tiled range
    /// has room, then above 512 MB. A big program (IntelliJ) would fill the
    /// upper half too, where every process's DLLs and shared memory go.
    pub fn alloc_low64(&mut self, size: u32, flags: u32) -> Result<u32, VmError> {
        if has_high() && size != 0 && self.find_private_below(size, HIGH_BASE / 2).is_none() {
            match self.alloc_high(size, flags) {
                Err(VmError::NoMemory) => {}
                r => return r,
            }
        }
        self.alloc(size, flags, SegKind::Data, None)
    }

    /// Allocate per-process instance data for a DLL at the address its
    /// module reserved in the shared arena.
    pub fn alloc_instance(&mut self, base: u32, size: u32, flags: u32, seg: SegKind) -> Result<u32, VmError> {
        let size = whole_pages(size)?;
        let end = base + size.next_multiple_of(TILE);
        if self.regions.values().any(|r| base < r.reserved_end() && r.base < end) {
            return Err(VmError::InvalidAddress);
        }
        let state = if flags & pag::COMMIT != 0 { PageState::Committed } else { PageState::Reserved };
        self.insert(Region {
            base,
            size,
            flags: flags | pag::INSTANCE,
            pages: page_states(state, size)?,
            backing: Backing::Private,
            seg,
            seg_limit: None,
            access: Vec::new(),
            contents: None,
        });
        Ok(base)
    }

    /// The pages of the instance data at `base` have `contents` when they
    /// are first touched (none has been).
    pub fn set_contents(&mut self, base: u32, contents: &Arc<Vec<u8>>) {
        if let Some(r) = self.region_mut(base) {
            r.contents = Some(contents.clone());
        }
    }

    /// Whether untouched pages at `va` have contents, not zeros.
    pub fn has_contents(&self, va: u64) -> bool {
        u32::try_from(va).is_ok_and(|a| self.region(a).is_some_and(|r| r.contents.is_some()))
    }

    /// The instance data at `base` starts over, as `set_contents` has it:
    /// the pages that were touched. False if it has no such contents.
    pub fn restart(&mut self, base: u32) -> bool {
        let Some((size, Some(c))) = self.region(base).map(|r| (r.size, r.contents.clone())) else { return false };
        let zeros = [0u8; PAGE as usize];
        for at in (0..size).step_by(PAGE as usize) {
            let e = paging::entry(self.root, (base + at) as u64).unwrap_or(0);
            if e & PRESENT != 0 || crate::swap::is_swapped(e) {
                let from = c.get(at as usize..).unwrap_or(&[]);
                let from = &from[..from.len().min(PAGE as usize)];
                self.poke_bytes(base + at, from);
                self.poke_bytes(base + at + from.len() as u32, &zeros[from.len()..]);
            }
        }
        true
    }

    /// Whether the region at `base` is the DLL object mapped there, not
    /// memory of the program's own.
    pub fn is_dll_object(&self, base: u32) -> bool {
        self.region(base).is_some_and(|r| r.base == base && (matches!(r.backing, Backing::Shared(_)) || r.flags & pag::INSTANCE != 0))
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
            access: Vec::new(),
            contents: None,
        });
    }

    /// Release the object starting at `base`.
    pub fn free(&mut self, base: u32) -> Result<(), VmError> {
        let r = self.regions.remove(&base).ok_or(VmError::InvalidAddress)?;
        if r.base < HIGH_BASE && r.reserved_end() > SHARED_FLOOR && matches!(r.backing, Backing::Private) {
            low_private().lock().remove(&(r.base, self.root));
        }
        if !self.aliases.is_empty() {
            self.aliases.retain(|a| a.0 != base);
            self.drop_aliases(r.base, r.base + r.size);
        }
        if r.base >= HIGH_BASE && matches!(r.backing, Backing::Private) {
            self.update_high_end();
        }
        // A debugger's aliases of the pages go first (DBG_N_AliasFree).
        if matches!(r.backing, Backing::Private) {
            crate::api::debug::memory_freed(self.root, r.base, r.base + r.size);
        }
        let mut frames = Freed::new(self);
        let mut unmapped = false;
        for i in 0..r.size / PAGE {
            let va = (r.base + i * PAGE) as u64;
            if let Some(old) = paging::unmap(self.root, va) {
                unmapped = true;
                if matches!(r.backing, Backing::Private) || old & paging::SW_COW != 0 {
                    frames.push(old);
                }
            }
        }
        // Other CPUs running this process must forget the pages before
        // the frames can be reused.
        if unmapped {
            self.shootdown();
        }
        drop(frames);
        self.clear_descriptors(r.base, r.reserved_end());
        Ok(())
    }

    /// Before an alias of [first, end): of what every process has in common
    /// the process gets its own copy, for the alias can be made writable.
    pub fn own_pages(&mut self, first: u32, end: u32) -> bool {
        !self.region(first).is_some_and(|r| r.common()) || self.patch_code(first, end - first, None)
    }

    /// The region at `alias` shows the frames of [first, end).
    pub fn note_alias(&mut self, alias: u32, first: u32, end: u32) {
        self.aliases.push((alias, first, end));
    }

    /// Free the aliases of pages about to lose their frames: through one
    /// that stayed the program would use memory that is another's by then.
    fn drop_aliases(&mut self, first: u32, end: u32) {
        while let Some(&(a, ..)) = self.aliases.iter().find(|a| a.1 < end && a.2 > first) {
            self.aliases.retain(|x| x.0 != a);
            let _ = self.free(a);
        }
    }

    /// Commit or decommit pages (DosSetMem).
    pub fn set_mem(&mut self, addr: u32, size: u32, flags: u32) -> Result<(), VmError> {
        // Shared code or constant data made writable (a DLL's, or a
        // program's, which its instances share; the information segments): this process's own copy of all of it first, so
        // that its writes are its own.
        //
        // The range is all in one object. (Its end must not wrap: the loops
        // below would go on through everything the process has mapped.)
        let end = addr.checked_add(size).ok_or(VmError::InvalidAddress)?;
        let (b, n, common, image) =
            self.region(addr).filter(|r| end <= r.end()).map(|r| (r.base, r.size, r.common(), r.image())).ok_or(VmError::InvalidAddress)?;
        if size == 0 {
            return Ok(());
        }
        // Which pages there are is the same for all who have the object: one
        // process cannot take them from the others.
        if image && flags & pag::DECOMMIT != 0 {
            return Err(VmError::AccessDenied);
        }
        if common && flags & pag::WRITE != 0 && flags & pag::DECOMMIT == 0 && !self.patch_code(b, n, None) {
            return Err(VmError::NoMemory);
        }
        // (Committed again, they are zeros.)
        if flags & pag::DECOMMIT != 0 && self.region(b).is_some_and(|r| r.contents.is_some()) {
            if !self.populate(b, n) {
                return Err(VmError::NoMemory);
            }
            if let Some(r) = self.region_mut(b) {
                r.contents = None;
            }
        }
        if flags & pag::DECOMMIT != 0 {
            self.drop_aliases(addr & !(PAGE - 1), end);
        }
        let root = self.root;
        let mut frames = Freed::new(self);
        let r = self.region_mut(addr).ok_or(VmError::InvalidAddress)?;
        let first = (addr - r.base) / PAGE;
        let last = (end - 1 - r.base) / PAGE;
        let mut changed = false;
        for i in first..=last {
            let va = (r.base + i * PAGE) as u64;
            if flags & pag::DECOMMIT != 0 {
                r.set_page_state(i as usize, PageState::Reserved);
                if let Some(old) = paging::unmap(root, va) {
                    changed = true;
                    if matches!(r.backing, Backing::Private) || old & paging::SW_COW != 0 {
                        frames.push(old);
                    }
                }
            } else if image {
                if flags & pag::COMMIT != 0 && r.page_state(i as usize) == PageState::Reserved {
                    r.set_page_state(i as usize, PageState::Committed);
                }
            } else if flags & pag::COMMIT != 0 {
                let st = if flags & pag::GUARD != 0 { PageState::Guard } else { PageState::Committed };
                r.set_page_state(i as usize, st);
                // A page already there keeps its frame, but its next touch
                // must fault (a stack that grows down again over pages it
                // has used, after a program has set its guard page anew).
                if st == PageState::Guard {
                    if let Some(old) = paging::entry(root, va) {
                        if old & PRESENT != 0 && old & USER != 0 {
                            paging::set_entry(root, va, old & !USER);
                            changed = true;
                        }
                    }
                }
            } else if flags & pag::GUARD == 0 && flags & 7 != 0 && r.page_state(i as usize) == PageState::NoAccess {
                r.set_page_state(i as usize, PageState::Committed);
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
            r.set_access(first as usize, last as usize, flags & ACCESS)?;
            // Re-protect present pages.
            for i in first..=last {
                let va = (r.base + i * PAGE) as u64;
                if let Some(old) = paging::entry(root, va) {
                    if old & PRESENT != 0 || crate::swap::is_swapped(old) {
                        let mut e = old & !WRITABLE;
                        if flags & pag::WRITE != 0 {
                            e |= WRITABLE;
                        }
                        // (From no access at all: set_no_access.)
                        if old & PRESENT != 0 && r.page_state(i as usize) == PageState::Committed {
                            e |= USER;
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
        drop(frames);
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
            // A shared image's page states are everyone's: only this
            // process's page table changes, for which the page must be there.
            let image = self.region(va).is_some_and(|r| r.image());
            if image && on && !self.populate(va, PAGE) {
                return Err(VmError::NoMemory);
            }
            let r = self.region_mut(va).ok_or(VmError::InvalidAddress)?;
            let i = ((va - r.base) / PAGE) as usize;
            match (r.page_state(i), on) {
                _ if image => {}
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
        flush_others(&self.cpus);
    }

    /// The process is made: `lock` guards this from now on.
    pub fn settle(lock: &SpinLock<AddressSpace>) {
        lock.lock().home = lock as *const _ as usize;
    }

    /// Whether the calling thread may sleep: it holds no spin lock but this
    /// address space's, and is not an interrupt handler.
    pub(crate) fn can_wait(&self) -> bool {
        !self.no_wait
            && crate::sync::held_spin_locks() == (self.home != 0) as u32
            && crate::smp::this().irq_depth.load(core::sync::atomic::Ordering::Relaxed) == 0
            && crate::task::sched::current_opt().is_some_and(|t| !t.is_idle() && t.state() != crate::task::thread::State::Dead)
    }

    /// Run `f`, which sleeps, without the lock. Anything may have changed
    /// afterwards.
    pub(crate) fn relaxed<R>(&self, f: impl FnOnce() -> R) -> R {
        match self.home {
            0 => f(),
            lock => unsafe { (*(lock as *const SpinLock<AddressSpace>)).relax(f) },
        }
    }

    /// No frame was free: wait for some, if that helps and is possible.
    #[inline(never)]
    pub(crate) fn wait_for_memory(&mut self, va: u64) -> bool {
        if !self.can_wait() {
            if crate::swap::active() {
                crate::swap::cannot_wait("memory for", va);
            }
            return false;
        }
        self.relaxed(crate::swap::wait_for_memory)
    }

    /// The page table bits a private page gets when it is mapped.
    pub(crate) fn page_bits(&self, va: u64) -> u64 {
        if va > u32::MAX as u64 {
            return self.page_bits64(va);
        }
        let Some(r) = self.region(va as u32) else { return 0 };
        let i = ((va as u32 - r.base) / PAGE) as usize;
        match r.page_state(i) {
            PageState::Committed if r.access(i) & pag::WRITE != 0 => USER | WRITABLE,
            PageState::Committed => USER,
            _ => 0,
        }
    }

    /// Read the page at `va`, whose page table entry `e` says that it is
    /// swapped out, and those after it if they are next in the file. The
    /// lock is let go meanwhile: on success the page was there when it was
    /// taken again, or something else has happened to it.
    #[inline(never)]
    pub(crate) fn bring_in(&mut self, va: u64, e: u64) -> Result<(), Fault> {
        use crate::swap;
        if !self.can_wait() {
            swap::cannot_wait("page", va);
            return Err(Fault::NoMemory);
        }
        let mut n = 1;
        if phys::free_count() > phys::low_water() {
            // (Entries change only with the lock held.)
            while n < swap::CLUSTER && paging::entry(self.root, va + n as u64 * PAGE as u64).is_some_and(|x| swap::follows(e, x, n)) {
                n += 1;
            }
        }
        let old: Vec<u64> = (0..n as u64).map(|k| paging::entry(self.root, va + k * PAGE as u64).unwrap_or(0)).collect();
        let got = self.relaxed(|| {
            let mut frames = Vec::new();
            while frames.len() < n {
                match phys::alloc_swapin() {
                    Some(f) => frames.push(f),
                    None if !frames.is_empty() => break,
                    None if swap::wait_for_memory() => {}
                    None => return Err(Fault::NoMemory),
                }
            }
            match swap::read(e, &frames) {
                Ok(n) => {
                    frames.drain(n..).for_each(phys::free);
                    Ok(frames)
                }
                Err(rc) => {
                    crate::println!("swap: page {va:#x} cannot be read from the swap file (error {rc})");
                    frames.into_iter().for_each(phys::free);
                    Err(Fault::NoMemory)
                }
            }
        })?;
        for (k, f) in got.into_iter().enumerate() {
            let at = va + k as u64 * PAGE as u64;
            // Still the same entry: the same page of the same object.
            let same = paging::entry(self.root, at) == Some(old[k]) && swap::is_swapped(old[k]);
            // The one asked for counts as used, the others may go first.
            let used = if k == 0 { paging::ACCESSED } else { 0 };
            let bits = if at > u32::MAX as u64 { self.page_bits(at) } else { self.page_bits(at) & !WRITABLE | old[k] & WRITABLE };
            if !same || !paging::map(self.root, at, f, bits | used) {
                phys::free(f);
            }
        }
        Ok(())
    }

    /// The frame of the page at `va`, committed and touched before, and the
    /// offset in it: swapped out since, it comes back.
    pub(crate) fn resident(&mut self, va: u64) -> Option<u64> {
        loop {
            let e = paging::entry(self.root, va).unwrap_or(0);
            if e & PRESENT != 0 {
                return Some((e & paging::ADDR_MASK) | (va & 0xfff));
            }
            if crate::swap::is_swapped(e) {
                self.bring_in(va & !0xfff, e).ok()?;
            } else if va > u32::MAX as u64 {
                // (It was all zeros, which is not kept.)
                if self.fault_in64(va, false) != Fault::Resolved {
                    return None;
                }
            } else if !self.populate(va as u32 & !0xfff, PAGE) {
                return None;
            }
        }
    }

    /// The objects with pages in `[addr, addr + len)` stay in memory from
    /// now on: their frames get known elsewhere.
    pub fn fix(&mut self, addr: u32, len: u32) {
        let end = addr.saturating_add(len);
        for r in self.regions.range_mut(..end).rev().map(|(_, r)| r).take_while(|r| r.base + r.size > addr) {
            r.flags |= pag::FIXED;
        }
    }

    /// mprotect of committed pages.
    pub fn protect(&mut self, addr: u32, size: u32, prot: u32) -> Result<(), VmError> {
        let at = addr & !(PAGE - 1);
        let n = size.checked_add(addr - at + PAGE - 1).ok_or(VmError::InvalidAddress)? & !(PAGE - 1);
        if n == 0 {
            return Ok(());
        }
        self.set_no_access(at, n, prot == 0)?;
        if prot == 0 { Ok(()) } else { self.set_mem(at, n, prot) }
    }

    /// Bring the page containing `addr` in. `write` requests write access.
    /// Returns the result for the fault handler. Waits for memory or the
    /// swap file if necessary, without the lock.
    pub fn fault_in(&mut self, addr: u32, write: bool) -> Fault {
        let va = (addr & !(PAGE - 1)) as u64;
        if cfg!(debug_assertions)
            && !self.can_wait()
            && self.region(addr).is_some_and(|r| matches!(r.backing, Backing::Private) && r.flags & pag::FIXED == 0)
        {
            crate::swap::cannot_wait("(debug) page", va);
        }
        loop {
            match self.fault_once(addr, write) {
                Fault::Swapped => {
                    let e = paging::entry(self.root, va).unwrap_or(0);
                    if let Err(f) = self.bring_in(va, e) {
                        return f;
                    }
                }
                Fault::NoMemory if self.wait_for_memory(va) => {}
                f => return f,
            }
        }
    }

    fn fault_once(&mut self, addr: u32, write: bool) -> Fault {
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
        if r.access(i) == 0 {
            return Fault::Protection;
        }
        if let Some(e) = paging::entry(root, va) {
            if e & PRESENT != 0 {
                // Present but faulted: a protection problem.
                return if e & USER == 0 || write && e & WRITABLE == 0 { Fault::Protection } else { Fault::Resolved };
            }
            if crate::swap::is_swapped(e) {
                return Fault::Swapped;
            }
        }
        if write && r.access(i) & pag::WRITE == 0 {
            return Fault::Protection;
        }
        let frame = match &r.backing {
            Backing::Private => r.fresh(i),
            Backing::Shared(s) => s.frame(i),
        };
        let Some(frame) = frame else { return Fault::NoMemory };
        let mut flags = USER;
        if r.access(i) & pag::WRITE != 0 {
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

    /// Whether a page is committed (a guard page is).
    pub fn committed(&self, page: u32) -> bool {
        self.region(page).is_some_and(|r| r.page_state(((page - r.base) / PAGE) as usize) != PageState::Reserved)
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

    /// The pages [addr, addr + size) of a DLL's shared code (or constant
    /// data) become this
    /// process's own, for it to patch (Windows' copy on write: Detours
    /// puts jumps into KERNEL32's functions), and may be written (`write`)
    /// or not. False if it is not such code.
    pub fn patch_code(&mut self, addr: u32, size: u32, write: Option<bool>) -> bool {
        let root = self.root;
        let Some(r) = self.region(addr) else { return false };
        let code = r.common();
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
            let Some(pa) = self.resident(va) else { return false };
            let n = (PAGE as usize - (va as usize & 0xfff)).min(data.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys::phys_to_virt(pa), n) };
            done += n;
        }
        true
    }

    /// Kernel-privileged write (loader): commits the pages and ignores the
    /// user protection.
    pub fn poke_bytes(&mut self, addr: u32, data: &[u8]) -> bool {
        let end = addr as u64 + data.len() as u64;
        let mut va = addr as u64 & !(PAGE as u64 - 1);
        while va < end {
            let lo = va.max(addr as u64);
            let hi = (va + PAGE as u64).min(end);
            let chunk = &data[(lo - addr as u64) as usize..(hi - addr as u64) as usize];
            if !self.poke_page(va, (lo - va) as usize, chunk) {
                return false;
            }
            va += PAGE as u64;
        }
        true
    }

    /// Make `frame`, filled by the loader, the page at `va` of a private
    /// region where no page is yet (the frame is the region's then); false
    /// if it cannot be, and the frame is still the caller's.
    pub fn give_page(&mut self, va: u32, frame: u64) -> bool {
        let root = self.root;
        let e = paging::entry(root, va as u64).unwrap_or(0);
        if e & PRESENT != 0 || crate::swap::is_swapped(e) {
            return false;
        }
        let Some(r) = self.region_mut(va).filter(|r| matches!(r.backing, Backing::Private) && r.contents.is_none()) else { return false };
        let i = ((va - r.base) / PAGE) as usize;
        let writable = r.access(i) & pag::WRITE != 0;
        if r.page_state(i) == PageState::Reserved {
            r.set_page_state(i, PageState::Committed);
        }
        paging::map(root, va as u64, frame, if writable { USER | WRITABLE } else { USER })
    }

    /// [`poke_bytes`] for one page: `data` goes to `off` in the page at `va`.
    fn poke_page(&mut self, va: u64, off: usize, data: &[u8]) -> bool {
        // A private page not there yet is made with its contents: a frame
        // filled once, instead of zeroed and then copied over (the loader
        // writes every page of a program so).
        let root = self.root;
        let e = paging::entry(root, va).unwrap_or(0);
        if e & PRESENT == 0 && !crate::swap::is_swapped(e) {
            if let Some(r) = self.region_mut(va as u32).filter(|r| matches!(r.backing, Backing::Private) && r.contents.is_none()) {
                let i = ((va as u32 - r.base) / PAGE) as usize;
                let writable = r.access(i) & pag::WRITE != 0;
                if let Some(frame) = phys::alloc_user_unzeroed() {
                    if r.page_state(i) == PageState::Reserved {
                        r.set_page_state(i, PageState::Committed);
                    }
                    let page = phys::phys_to_virt(frame);
                    unsafe {
                        page.write_bytes(0, off);
                        core::ptr::copy_nonoverlapping(data.as_ptr(), page.add(off), data.len());
                        page.add(off + data.len()).write_bytes(0, PAGE as usize - off - data.len());
                    }
                    let flags = if writable { USER | WRITABLE } else { USER };
                    if !paging::map(root, va, frame, flags) {
                        phys::free(frame);
                        return false;
                    }
                    return true;
                }
            }
        }
        // What other processes share with this one only this one's copy is
        // written of (the address may be a program's: its stack pointer).
        if self.region(va as u32).is_some_and(|r| r.common()) && !self.patch_code(va as u32, PAGE, None) {
            return false;
        }
        if !self.populate(va as u32, PAGE) {
            return false;
        }
        let Some(pa) = self.resident(va + off as u64) else { return false };
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), phys::phys_to_virt(pa), data.len()) };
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
            let Some(pa) = self.resident(va) else { return false };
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
        let mut at = base & !(PAGE - 1);
        let end = at as u64 + size.next_multiple_of(PAGE) as u64;
        // (The object is looked up for each page: it may be gone after a
        // wait.)
        while (at as u64) < end {
            let va = at as u64;
            let Some(r) = self.region_mut(at) else { return false };
            let i = ((at - r.base) / PAGE) as usize;
            if r.page_state(i) == PageState::Reserved {
                r.set_page_state(i, PageState::Committed);
            }
            let e = paging::entry(root, va).unwrap_or(0);
            if e & PRESENT != 0 {
                at = at.wrapping_add(PAGE);
                if at == 0 {
                    break;
                }
                continue;
            }
            if crate::swap::is_swapped(e) {
                if self.bring_in(va, e).is_err() {
                    return false;
                }
                continue;
            }
            let frame = match &r.backing {
                Backing::Private => r.fresh(i),
                Backing::Shared(s) => s.frame(i),
            };
            let Some(frame) = frame else {
                if self.wait_for_memory(va) {
                    continue;
                }
                return false;
            };
            let mut flags = USER;
            if r.access(i) & pag::WRITE != 0 {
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
        let new_size = whole_pages(new_size)?;
        let (old_size, old_resv) = {
            let r = self.regions.get(&base).ok_or(VmError::InvalidAddress)?;
            (r.size, r.reserved_end())
        };
        if new_size <= old_size {
            return Ok(());
        }
        let new_end = base.checked_add(new_size).and_then(|e| e.checked_next_multiple_of(TILE)).ok_or(VmError::NoMemory)?;
        if new_end > old_resv && !self.is_free(old_resv, new_end - old_resv) {
            return Err(VmError::NoMemory);
        }
        let r = self.regions.get_mut(&base).unwrap();
        if !matches!(r.backing, Backing::Private) {
            return Err(VmError::AccessDenied);
        }
        let more = (new_size / PAGE) as usize - r.pages.len();
        r.pages.try_reserve(more).map_err(|_| VmError::NoMemory)?;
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
        let of = |i: usize| (r.page_state(i), r.access(i));
        let (st, access) = of(first);
        let mut n = 1;
        let total = (r.size / PAGE) as usize;
        while first + n < total && of(first + n) == (st, access) && (n as u32 + 1) * PAGE <= max {
            n += 1;
        }
        let mut flags = access;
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
            access: Vec::new(),
            contents: None,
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
        if !s.own_pages(first, end) {
            return Err(8);
        }
        s.fix(first, end - first);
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
        arena: true,
    });
    d.insert(Region {
        base,
        size,
        flags,
        pages: Vec::new(),
        backing: Backing::Shared(obj),
        seg: SegKind::Data,
        seg_limit: None,
        access: Vec::new(),
        contents: None,
    });
    Ok(base + (addr - first))
}

/// Flush the TLBs of the other CPUs that run the process (`cpus`).
pub(crate) fn flush_others(cpus: &core::sync::atomic::AtomicU64) {
    // The page-table stores before must be visible before the mask is
    // read (a CPU joining sets its bit, then loads CR3 and walks the
    // tables): a full fence, which a SeqCst load alone is not on x86.
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    let mut mask = cpus.load(core::sync::atomic::Ordering::SeqCst);
    if mask & !crate::smp::this().bit() != 0 {
        for c in crate::smp::online() {
            if mask & c.bit() != 0 && c.flush_later() {
                mask &= !c.bit();
            }
        }
    }
    if mask & !crate::smp::this().bit() != 0 {
        crate::smp::tlb_shootdown(mask);
    }
}

/// Frames of pages just unmapped, to be freed once no CPU can reach them
/// through its TLB any more. Some at a time: a list of all of a large
/// object's would itself take memory, which there may be none of.
pub(crate) struct Freed {
    cpus: Arc<core::sync::atomic::AtomicU64>,
    frames: Vec<u64>,
}

impl Freed {
    pub fn new(space: &AddressSpace) -> Freed {
        Freed { cpus: space.cpus.clone(), frames: Vec::new() }
    }

    /// The frame of the old entry `e`.
    pub fn push(&mut self, e: u64) {
        self.frames.push(e & paging::ADDR_MASK);
        if self.frames.len() == 1024 {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        if !self.frames.is_empty() {
            flush_others(&self.cpus);
            self.frames.drain(..).for_each(phys::free);
        }
    }
}

impl Drop for Freed {
    fn drop(&mut self) {
        self.flush();
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        // Never free the tables we are running on, nor those idle CPUs
        // still have loaded: asked to flush, they let go of them.
        let was = crate::arch::interrupts_enabled();
        crate::arch::disable_interrupts();
        if crate::smp::this().lazy().is_some_and(|l| l.0 == self.root) {
            crate::smp::leave_lazy();
        }
        if was {
            crate::arch::enable_interrupts();
        }
        let on = self.cpus.load(core::sync::atomic::Ordering::SeqCst) & !crate::smp::this().bit();
        if on != 0 {
            crate::smp::tlb_shootdown(on);
        }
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
    /// In the swap file (`fault_in` and `fault_in64` do not return it).
    Swapped,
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
