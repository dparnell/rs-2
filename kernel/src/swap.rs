//! The swap file (SWAPPER.DAT, CONFIG.SYS `SWAPPATH=`): programs' memory
//! goes to disk when there is not enough of it (docs/ARCHITECTURE.md,
//! "Swapping").
//!
//! What goes: pages of private memory, of 32-bit programs and above 4 GB.
//! Shared memory, DLLs' shared objects and everything of the kernel's stay,
//! and so do regions marked `pag::FIXED`, whose frames something knows by
//! their physical addresses.
//!
//! A page swapped out is an entry in the page table that is not present and
//! says where it is ([`entry`]). Such a page belongs to one address space
//! only, so its place in the file is free again when the entry goes:
//! `paging::map` and `paging::unmap` call [`release`].
//!
//! **Out** ([`swapper`], one thread): when fewer frames are free than
//! `phys::low_water`, the "accessed" bits of the page tables tell which pages
//! have not been used since the last round (a clock over all processes).
//! Under the address space's lock they are unmapped, the other CPUs' TLBs
//! flushed, and the contents copied to a buffer; the frames are free at
//! once, and the buffer is written with no lock held. A page of zeros takes
//! no room: it becomes one that was never touched (not in a DLL's data,
//! whose untouched pages have contents).
//!
//! **In** (`AddressSpace::bring_in`, the thread that touches the page): the
//! lock of the address space is let go for the disk's time
//! (`SpinLock::relax`). A thread that holds another spin lock cannot wait
//! so: the access fails and the log says where ([`cannot_wait`]). Kernel code
//! must not touch programs' memory with a spin lock of its own held.
//!
//! The file's blocks are found once, when the file is made or grown, and
//! then read and written without the file system and the disk cache, whose
//! locks and memory the swapper must not need.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::fs::block::{BlockDev, CacheKind};
use crate::mm::paging::{self, ACCESSED, ADDR_MASK, PRESENT, SW_COW, WRITABLE};
use crate::mm::phys::{self, phys_to_virt};
use crate::sync::{Mutex, SpinLock};
use crate::task::{process, WaitQueue};
use crate::vm::{pag, AddressSpace, Backing, PAGE};

const PAGE64: u64 = PAGE as u64;
/// Pages written in one go.
const BATCH: usize = 32;
/// Page table entries looked at with an address space locked.
const SCAN: usize = 512;
/// Pages read at once when the next ones in memory are next in the file too.
pub const CLUSTER: usize = 8;
/// How the file grows: in pages.
const GROW: u32 = 4096;
const GROW_STEP: u64 = GROW as u64 * PAGE64;

/// Free places kept ahead of need: growing the file takes time and memory.
fn ahead() -> u32 {
    (phys::total_frames() / 8).clamp(8192, 65536) as u32
}

// ---- Page table entries ----

/// Not present, but swapped out (bit 11 is ignored by the CPU).
const MARK: u64 = 1 << 11;

/// Bit 1: as in the entry of the page, whether programs may write to it
/// (DosSetMem for a part of an object is known by its pages only). Bits
/// 12-43: the place in the file, in pages. Bits 44-62: a number that
/// changes from batch to batch, so that the entry of a page read while its
/// place was freed and used again differs.
fn entry(slot: u32, batch: u64, writable: u64) -> u64 {
    MARK | writable & WRITABLE | (slot as u64) << 12 | (batch & 0x7_ffff) << 44
}

pub fn is_swapped(e: u64) -> bool {
    e & (PRESENT | MARK) == MARK
}

fn slot_of(e: u64) -> u32 {
    (e >> 12) as u32
}

/// Whether `e` follows `first` in the file by `k` pages.
pub fn follows(first: u64, e: u64, k: usize) -> bool {
    is_swapped(e) && slot_of(e) as u64 == slot_of(first) as u64 + k as u64
}

// ---- The file ----

struct Swap {
    /// The volume's device, without the cache.
    dev: Arc<dyn BlockDev>,
    /// Where the file is: (offset in it, length, offset on `dev`), bytes.
    runs: Vec<(u64, u64, u64)>,
    /// A bit per page of the file: in use.
    map: Vec<u64>,
    slots: u32,
    used: u32,
    /// Where to look for free places.
    next: u32,
    batch: u64,
    /// The places being written, whose pages are in the buffer.
    flight: Vec<u32>,
    buffer: *mut u8,
    /// Writing failed: the buffer keeps its pages for good, and no more are
    /// swapped out.
    broken: bool,
}

unsafe impl Send for Swap {}

static SWAP: SpinLock<Option<Swap>> = SpinLock::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The system is shutting down: the file does not grow any more.
static CLOSING: AtomicBool = AtomicBool::new(false);
/// Pages written and read, for the log and tests.
static OUT: AtomicU64 = AtomicU64::new(0);
static IN: AtomicU64 = AtomicU64::new(0);

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Pages the file can still take.
pub fn free_pages() -> u64 {
    if !active() {
        return 0;
    }
    SWAP.lock().as_ref().filter(|s| !s.broken).map_or(0, |s| (s.slots - s.used) as u64)
}

/// Pages in the file, in use, written and read so far.
pub fn counters() -> [u32; 4] {
    let (slots, used) = SWAP.lock().as_ref().map_or((0, 0), |s| (s.slots, s.used));
    [slots, used, OUT.load(Ordering::Relaxed) as u32, IN.load(Ordering::Relaxed) as u32]
}

impl Swap {
    /// `n` pages from `slot` as pieces on the device: (offset, length).
    fn pieces(&self, slot: u32, n: usize) -> Vec<(u64, usize)> {
        let (mut at, end) = (slot as u64 * PAGE64, (slot as u64 + n as u64) * PAGE64);
        let mut v = Vec::new();
        let mut i = self.runs.partition_point(|r| r.0 + r.1 <= at);
        while at < end {
            let Some(&(off, len, disk)) = self.runs.get(i) else { break };
            let k = (off + len).min(end) - at;
            v.push((disk + (at - off), k as usize));
            at += k;
            i += 1;
        }
        v
    }

    fn is_used(&self, s: u32) -> bool {
        self.map[s as usize / 64] >> (s % 64) & 1 != 0
    }

    /// Take up to `n` free places in a row, from where the last ones were.
    fn take(&mut self, n: usize) -> Vec<u32> {
        let mut v = Vec::new();
        if self.broken {
            return v;
        }
        let start = if self.next < self.slots { self.next } else { 0 };
        let (mut s, mut seen) = (start, 0);
        while seen < self.slots {
            if v.is_empty() && s % 64 == 0 && self.map[s as usize / 64] == !0 {
                (s, seen) = (s + 64, seen + 64);
                if s >= self.slots {
                    s = 0;
                }
                continue;
            }
            seen += 1;
            if !self.is_used(s) {
                v.push(s);
                if v.len() == n {
                    break;
                }
            } else if !v.is_empty() {
                break;
            }
            s += 1;
            if s == self.slots {
                if !v.is_empty() {
                    break;
                }
                s = 0;
            }
        }
        for &s in &v {
            self.map[s as usize / 64] |= 1 << (s % 64);
            self.next = s + 1;
        }
        self.used += v.len() as u32;
        v
    }

    fn give(&mut self, s: u32) {
        if s < self.slots && self.is_used(s) {
            self.map[s as usize / 64] &= !(1 << (s % 64));
            self.used -= 1;
        }
    }

    /// The page at `slot` in the buffer, if it is still being written.
    fn in_flight(&self, slot: u32) -> Option<*const u8> {
        let i = self.flight.iter().position(|&s| s == slot)?;
        Some(unsafe { self.buffer.add(i * PAGE as usize) })
    }
}

/// A page table entry goes away or gets a page: its place in the file, if
/// it has one, is free.
pub fn release(e: u64) {
    if is_swapped(e) {
        if let Some(s) = SWAP.lock().as_mut() {
            s.give(slot_of(e));
        }
    }
}

/// Read the pages from entry `e`'s place on into `frames`: how many of them
/// were read, at least one. Sleeps.
pub fn read(e: u64, frames: &[u64]) -> Result<usize, u32> {
    let slot = slot_of(e);
    let (dev, pieces) = {
        let g = SWAP.lock();
        let s = g.as_ref().ok_or(crate::api::err::NOT_READY)?;
        if let Some(p) = s.in_flight(slot) {
            unsafe { core::ptr::copy_nonoverlapping(p, phys_to_virt(frames[0]), PAGE as usize) };
            return Ok(1);
        }
        // Up to one that is still being written.
        let n = (1..frames.len()).find(|&k| s.in_flight(slot + k as u32).is_some()).unwrap_or(frames.len());
        (s.dev.clone(), s.pieces(slot, n))
    };
    let mut b = alloc::vec![0u8; pieces.iter().map(|p| p.1).sum()];
    let ss = dev.sector_size() as u64;
    let mut at = 0;
    for (disk, n) in pieces {
        dev.read(disk / ss, &mut b[at..at + n])?;
        at += n;
    }
    for (p, &f) in b.chunks(PAGE as usize).zip(frames) {
        unsafe { core::ptr::copy_nonoverlapping(p.as_ptr(), phys_to_virt(f), PAGE as usize) };
    }
    let n = b.len() / PAGE as usize;
    IN.fetch_add(n as u64, Ordering::Relaxed);
    if n == 0 { Err(crate::api::err::NOT_READY) } else { Ok(n) }
}

// ---- Waiting ----

/// Threads waiting for free frames, and the swapper for something to do.
static WAITERS: WaitQueue = WaitQueue::new();
static KICK: WaitQueue = WaitQueue::new();
static KICKED: AtomicBool = AtomicBool::new(false);
/// Frames someone wants free, for something big.
static WANT: AtomicU64 = AtomicU64::new(0);
/// How often the swapper has found nothing to free.
static FAILS: AtomicU32 = AtomicU32::new(0);

fn kick() {
    KICKED.store(true, Ordering::SeqCst);
    KICK.wake_one();
}

/// Wait until there are free frames for programs again: from the disk cache,
/// else from the swapper. False: there is nothing left to free. Sleeps.
pub fn wait_for_memory() -> bool {
    if crate::linux::volume::reclaim(1024) > 0 {
        return true;
    }
    if !active() {
        return crate::fs::cache::reclaim(1024) > 0;
    }
    if crate::fs::cache::trim(1024) > 0 {
        return true;
    }
    let fails = FAILS.load(Ordering::SeqCst);
    kick();
    let enough = || phys::free_count() > phys::USER_RESERVE + BATCH as u64;
    WAITERS.wait_uninterruptible_until(crate::irq::ticks() + 30 * crate::irq::HZ, || enough() || FAILS.load(Ordering::SeqCst) != fails);
    phys::free_count() > phys::USER_RESERVE || crate::fs::cache::reclaim(1024) > 0
}

/// `make_room` for the kernel's heap, whose callers may hold anything: true
/// if it is worth another try.
pub fn make_room_if_possible(bytes: u64) -> bool {
    // (Not whether interrupts are on: API calls run with them off.)
    let may = crate::sync::held_spin_locks() == 0
        && crate::smp::this().irq_depth.load(Ordering::Relaxed) == 0
        && active()
        && crate::task::sched::current_opt().is_some_and(|t| !t.is_idle() && t.state() != crate::task::thread::State::Dead)
        && ![&SWAPPER, &GROWER].iter().any(|t| t.load(Ordering::Relaxed) == this_thread());
    if may {
        make_room(bytes);
    }
    may
}

/// The swapper's thread and the one that makes the file larger, which must
/// not wait for themselves.
static SWAPPER: AtomicU64 = AtomicU64::new(0);
static GROWER: AtomicU64 = AtomicU64::new(0);

fn this_thread() -> u64 {
    crate::task::sched::current_opt().map_or(0, |t| Arc::as_ptr(&t) as u64)
}

/// Make `bytes` of memory free, if swapping can, for something big that is
/// about to be read (a program's file). Sleeps; best effort.
pub fn make_room(bytes: u64) {
    let want = bytes.div_ceil(PAGE64) + phys::low_water();
    if !active() || phys::free_count() >= want || want > phys::total_frames() {
        return;
    }
    let fails = FAILS.load(Ordering::SeqCst);
    WANT.fetch_max(want, Ordering::SeqCst);
    kick();
    WAITERS.wait_uninterruptible_until(crate::irq::ticks() + 10 * crate::irq::HZ, || {
        phys::free_count() >= want || FAILS.load(Ordering::SeqCst) != fails
    });
}

/// Kernel code touched a page that is not in memory where it cannot wait for
/// it: the access fails. Say where, once for each place, so that it can be
/// put right. (Debug builds look at every access: `fault_in`.)
pub fn cannot_wait(what: &str, va: u64) {
    static SAID: SpinLock<[u64; 64]> = SpinLock::new([0; 64]);
    let rbp: u64;
    unsafe { core::arch::asm!("mov {}, rbp", out(reg) rbp) };
    // The return addresses of the callers are the place.
    let (mut at, mut place) = (rbp, 0u64);
    for _ in 0..10 {
        if at < 0xffff_8000_0000_0000 || at % 8 != 0 {
            break;
        }
        let f = unsafe { *(at as *const [u64; 2]) };
        place = place.rotate_left(7) ^ f[1];
        at = f[0];
    }
    let new = {
        let mut s = SAID.lock();
        !s.contains(&place) && s.iter_mut().find(|x| **x == 0).map(|x| *x = place).is_some()
    };
    if new {
        crate::println!("swap: {what} {va:#x} needed with {} spin lock(s) held", crate::sync::held_spin_locks());
        crate::backtrace(rbp);
    }
}

// ---- Swapping out ----

impl AddressSpace {
    /// The first private object, not fixed, with pages at or after `from`:
    /// where they start and end.
    fn swappable_from(&self, from: u64) -> Option<(u64, u64)> {
        if self.pinned {
            return None;
        }
        if from <= u32::MAX as u64 {
            let before = self.regions.range(..=from as u32).next_back();
            let after = self.regions.range(from as u32..);
            let low = before.into_iter().chain(after).find(|(_, r)| {
                matches!(r.backing, Backing::Private) && r.flags & pag::FIXED == 0 && r.base as u64 + r.size as u64 > from
            });
            if let Some((_, r)) = low {
                return Some((from.max(r.base as u64), r.base as u64 + r.size as u64));
            }
        }
        let before = self.high64.range(..=from).next_back();
        let after = self.high64.range(from..);
        before.into_iter().chain(after).find(|(_, r)| r.end() > from && r.kind != crate::vm64::Kind64::Shared).map(|(_, r)| (from.max(r.base), r.end()))
    }

    /// Unmap up to `max` pages, from `from` on, that were not used since
    /// the last look (all: `any`): (address, entry) of each, and where to go
    /// on (None: this was the end). The other CPUs' TLBs are flushed.
    fn idle_pages(&mut self, from: u64, max: usize, any: bool) -> (Vec<(u64, u64)>, Option<u64>) {
        const SPAN: u64 = 2 << 20;
        let mut out = Vec::new();
        let (mut at, mut looked, mut changed) = (from, 0, false);
        let next = 'all: loop {
            let Some((start, end)) = self.swappable_from(at) else { break None };
            at = start;
            while at < end {
                if looked == SCAN || out.len() == max {
                    break 'all Some(at);
                }
                looked += 1;
                // No page table: nothing in these 2 MB.
                let Some(e) = paging::entry(self.root, at) else {
                    at = (at / SPAN + 1) * SPAN;
                    continue;
                };
                if e & PRESENT != 0 && e & SW_COW == 0 {
                    if e & paging::DIRTY != 0 && self.is_file64(at) {
                        // A mapped file's page that is not written yet.
                    } else if e & ACCESSED != 0 && !any {
                        paging::set_entry(self.root, at, e & !ACCESSED);
                        changed = true;
                    } else {
                        paging::unmap(self.root, at);
                        out.push((at, e));
                    }
                }
                at += PAGE64;
            }
        };
        if changed || !out.is_empty() {
            self.shootdown();
        }
        (out, next)
    }
}

/// Where the clock's hand is.
struct Hand {
    pid: u32,
    at: u64,
}

enum Step {
    /// Pages freed; their processes go on.
    Freed(usize),
    /// Past the last process.
    Round,
    /// No place left in the file.
    Full,
}

/// Look at the next few pages and swap out those not in use.
fn step(h: &mut Hand, any: bool) -> Step {
    let Some(p) = process::all().into_iter().filter(|p| p.pid >= h.pid).min_by_key(|p| p.pid) else {
        *h = Hand { pid: 0, at: 0 };
        return Step::Round;
    };
    if p.pid != h.pid {
        *h = Hand { pid: p.pid, at: 0 };
    }
    let places = SWAP.lock().as_mut().map(|s| s.take(BATCH)).unwrap_or_default();
    if places.is_empty() {
        return Step::Full;
    }
    let (mut frames, mut flight, mut dropped) = (Vec::new(), Vec::new(), 0);
    let more;
    {
        let mut sp = p.space.lock();
        let (pages, next) = sp.idle_pages(h.at, places.len(), any);
        more = next;
        let mut g = SWAP.lock();
        if let Some(s) = g.as_mut() {
            s.batch += 1;
            for &(va, e) in &pages {
                let f = e & ADDR_MASK;
                // (One of zeros comes back with the object's own access.)
                let usual = e & WRITABLE == sp.page_bits(va) & WRITABLE;
                let data = unsafe { core::slice::from_raw_parts(phys_to_virt(f) as *const u64, PAGE as usize / 8) };
                if sp.let_go64(va) {
                    dropped += 1;
                } else if usual && data.iter().all(|&w| w == 0) && !sp.has_contents(va) || sp.is_file64(va) {
                    frames.push(f);
                } else {
                    let slot = places[flight.len()];
                    unsafe { core::ptr::copy_nonoverlapping(phys_to_virt(f), s.buffer.add(flight.len() * PAGE as usize), PAGE as usize) };
                    paging::set_entry(sp.root, va, entry(slot, s.batch, e));
                    flight.push(slot);
                    frames.push(f);
                }
            }
            s.flight = flight.clone();
        }
    }
    match more {
        Some(at) => h.at = at,
        None => *h = Hand { pid: h.pid + 1, at: 0 },
    }
    for &f in &frames {
        phys::free(f);
    }
    if !flight.is_empty() {
        write(&flight);
    }
    if let Some(s) = SWAP.lock().as_mut() {
        for &slot in &places[flight.len()..] {
            s.give(slot);
        }
    }
    Step::Freed(frames.len() + dropped)
}

/// Write the buffer's pages to their places, which follow one another.
fn write(flight: &[u32]) {
    let (dev, pieces, buffer) = {
        let g = SWAP.lock();
        let s = g.as_ref().unwrap();
        (s.dev.clone(), s.pieces(flight[0], flight.len()), s.buffer as *const u8)
    };
    let b = unsafe { core::slice::from_raw_parts(buffer, flight.len() * PAGE as usize) };
    let ss = dev.sector_size() as u64;
    let (mut at, mut r) = (0, Ok(()));
    for (disk, n) in pieces {
        r = r.and_then(|_| dev.write(disk / ss, &b[at..at + n]));
        at += n;
    }
    let mut g = SWAP.lock();
    let s = g.as_mut().unwrap();
    match r {
        Ok(()) => {
            s.flight.clear();
            OUT.fetch_add(flight.len() as u64, Ordering::Relaxed);
        }
        Err(e) => {
            // The pages stay in the buffer, where `read` finds them.
            s.broken = true;
            drop(g);
            crate::println!("swap: writing to the swap file failed (error {e}): nothing more is swapped out");
        }
    }
}

/// `swaptest` on the kernel command line: swap pages out all the time, used
/// or not, so that every access to programs' memory meets some.
static TEST: AtomicBool = AtomicBool::new(false);

/// The thread that swaps out.
fn swapper() {
    SWAPPER.store(this_thread(), Ordering::Relaxed);
    let mut h = Hand { pid: 0, at: 0 };
    let mut said = false;
    loop {
        let test = TEST.load(Ordering::Relaxed);
        let period = if test { 5 } else { 50 };
        KICK.wait_uninterruptible_until(crate::irq::ticks() + period, || KICKED.swap(false, Ordering::SeqCst));
        if test {
            for _ in 0..16 {
                step(&mut h, true);
            }
        }
        let low = phys::low_water();
        let want = WANT.load(Ordering::SeqCst);
        let free = phys::free_count();
        // Only what this pass was about is done with: a larger request may
        // come at any time, and who made it waits for it.
        let done = || {
            let _ = WANT.compare_exchange(want, 0, Ordering::SeqCst, Ordering::SeqCst);
        };
        if free >= low.max(want) {
            done();
            WAITERS.wake_all();
            continue;
        }
        let target = (low + low / 2).max(want);
        crate::linux::volume::reclaim(target - free);
        crate::fs::cache::trim(target - free);
        // A round clears the "accessed" bits, the next one frees what has
        // not been used meanwhile. With no result the one after it takes
        // what there is, and if that is nothing, there is nothing.
        let (mut rounds, mut freed) = (0, 0);
        while phys::free_count() < target {
            match step(&mut h, rounds == 3) {
                Step::Freed(0) => {}
                Step::Freed(n) => {
                    (rounds, freed) = (0, freed + n);
                    WAITERS.wake_all();
                }
                // The file is about to grow.
                Step::Full if MAY_GROW.load(Ordering::SeqCst) => {
                    MORE.wake_one();
                    crate::task::sched::sleep_ms(5);
                }
                r => {
                    rounds = if matches!(r, Step::Full) { 4 } else { rounds + 1 };
                    if rounds == 4 {
                        FAILS.fetch_add(1, Ordering::SeqCst);
                        break;
                    }
                }
            }
        }
        if freed != 0 && !said {
            said = true;
            crate::println!("swap: memory is short: programs' idle pages go to the swap file");
        }
        done();
        WAITERS.wake_all();
        if rounds == 4 {
            // Nothing to free: not at once again for those who ask.
            crate::task::sched::sleep_ms(20);
        }
    }
}

// ---- Making the file ----

/// SWAPPATH=path [minfree [initial]]: where SWAPPER.DAT is, how much of the
/// disk it leaves free and how large it is at first, in KB.
#[derive(Clone)]
pub struct Path {
    dir: String,
    min_free: u64,
    initial: u64,
}

impl Path {
    pub fn parse(v: &str) -> Option<Path> {
        let mut w = v.split_ascii_whitespace();
        let dir = String::from(w.next()?.trim_end_matches('\\'));
        let mut kb = |default: u64| w.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(default) << 10;
        let min_free = kb(2048);
        Some(Path { dir, min_free, initial: kb(2048).max(2 << 20) })
    }
}

struct File {
    open: Arc<crate::fs::OpenFile>,
    fs: Arc<dyn crate::fs::FileSystem>,
    path: Path,
    /// The largest the file gets.
    max: u64,
    full: bool,
}

/// The file may still get larger; its thread waits for the need.
static MAY_GROW: AtomicBool = AtomicBool::new(false);
static MORE: WaitQueue = WaitQueue::new();

static FILE: Mutex<Option<File>> = Mutex::new(None);

/// After the disk checks at start-up: make SWAPPER.DAT and start swapping.
pub fn start(path: Option<Path>) {
    use crate::fs::{self, mode};
    let Some(path) = path else { return };
    let name = alloc::format!("{}\\SWAPPER.DAT", path.dir);
    let fail = |why: &str| crate::println!("swap: no swapping: SWAPPATH={}: {why}", path.dir);
    let Ok(full) = fs::path::canonical(&name, 2, &Default::default()) else { return fail("not a path") };
    let Ok(vol) = fs::fs_of(&full) else { return fail("no such drive") };
    let dev = vol.device().and_then(|d| d.uncached().or(Some(d)));
    let Some(dev) = dev.filter(|d| d.cache_kind() == CacheKind::Lazy && d.usb_device().is_none()) else {
        return fail("not a drive of a fixed disk");
    };
    if fs::unchecked(full.drive) {
        return fail("the drive was not shut down cleanly; run CHKDSK /F");
    }
    let rel = full.rel();
    let file = match vol.open(&rel).or_else(|_| vol.create(&rel, 0)) {
        Ok(f) => f,
        Err(e) => return fail(&alloc::format!("SWAPPER.DAT cannot be made (error {e})")),
    };
    if file.disk_runs().is_err() {
        drop(file);
        let _ = vol.delete(&rel);
        return fail("this file system cannot hold the swap file");
    }
    if file.size() > path.initial {
        let _ = file.set_size(path.initial);
    }
    // Nobody else may open, delete or move it, or lock the drive.
    let Ok(open) = fs::OpenFile::new(full, file, mode::READWRITE | mode::DENYREADWRITE) else { return fail("SWAPPER.DAT is in use") };
    let ram = phys::total_frames() * PAGE64;
    // HPFS's and FAT's files end at 4 GB.
    let max = (2 * ram).max(1 << 30).min((4 << 30) - (1 << 20));
    let buffer = alloc::vec![0u8; BATCH * PAGE as usize].leak().as_mut_ptr();
    *SWAP.lock() = Some(Swap {
        dev,
        runs: Vec::new(),
        map: Vec::new(),
        slots: 0,
        used: 0,
        next: 0,
        batch: 0,
        flight: Vec::new(),
        buffer,
        broken: false,
    });
    let initial = path.initial;
    *FILE.lock() = Some(File { open, fs: vol, path, max, full: false });
    crate::task::kthread::spawn("swapfile", move || {
        GROWER.store(this_thread(), Ordering::Relaxed);
        grow_to(initial);
        let mb = counters()[0] >> 8;
        if mb == 0 {
            crate::println!("swap: no swapping: there is no room for {name}");
            return;
        }
        crate::println!("swap: {name}, {mb} MB, up to {} MB", max >> 20);
        ACTIVE.store(true, Ordering::SeqCst);
        crate::task::kthread::spawn("swapper", swapper);
        MAY_GROW.store(true, Ordering::SeqCst);
        loop {
            let short = || {
                let [slots, used, ..] = counters();
                used != 0 && slots - used < ahead()
            };
            MORE.wait_uninterruptible_until(crate::irq::ticks() + 200, short);
            if !short() {
                continue;
            }
            let before = counters()[0];
            let more = grow_to((before + GROW) as u64 * PAGE64);
            if !more {
                MAY_GROW.store(false, Ordering::SeqCst);
                return;
            }
            if counters()[0] == before {
                // No memory for it just now.
                crate::task::sched::sleep_ms(20);
            }
        }
    });
}

/// `swaptest` on the command line.
pub fn test() {
    TEST.store(true, Ordering::Relaxed);
}

/// DosShutdown: the volumes are about to be closed.
pub fn closing() {
    CLOSING.store(true, Ordering::SeqCst);
    drop(FILE.lock());
}

/// Make the file `want` bytes long, as far as the disk has room, and use
/// what was added. False: it cannot grow any more.
fn grow_to(want: u64) -> bool {
    let mut g = FILE.lock();
    let Some(f) = g.as_mut() else { return false };
    let file = &f.open.file;
    let want = want.min(f.max);
    let mut room = f.fs.volume().map_or(0, |v| v.free_units as u64 * v.sectors_per_unit as u64 * v.bytes_per_sector as u64);
    while file.size() < want {
        if f.full || CLOSING.load(Ordering::SeqCst) {
            break;
        }
        // The file system needs some memory of its own.
        if phys::free_count() <= phys::USER_RESERVE / 4 {
            return true;
        }
        let size = (file.size() + GROW_STEP).min(want);
        if room < f.path.min_free + GROW_STEP || file.grow_raw(size).is_err() {
            f.full = true;
            crate::println!("swap: the swap file cannot grow beyond {} MB: the disk is full", file.size() >> 20);
        }
        room = room.saturating_sub(GROW_STEP);
    }
    let _ = file.flush();
    let runs = match file.disk_runs() {
        Ok(r) => r,
        Err(_) => return false,
    };
    // Whole, and on sector boundaries.
    let ss = SWAP.lock().as_ref().map_or(512, |s| s.dev.sector_size()) as u64;
    let mut end = 0;
    for &(off, len, disk) in &runs {
        if off != end || (len | disk) % ss != 0 {
            break;
        }
        end = off + len;
    }
    let slots = (end.min(file.size()) / PAGE64) as u32;
    // The cache must not write old data over what the swapper writes.
    let old = counters()[0] as u64 * PAGE64;
    if let Some(d) = f.fs.device() {
        if let Some(c) = d.cache() {
            for &(off, len, disk) in runs.iter().filter(|r| r.0 + r.1 > old) {
                let skip = old.saturating_sub(off);
                c.discard((disk + skip) / 512, (len - skip) / 512);
            }
        }
    }
    let mut g = SWAP.lock();
    if let Some(s) = g.as_mut().filter(|s| s.slots < slots) {
        s.runs = runs;
        s.map.resize(slots.div_ceil(64) as usize, 0);
        s.slots = slots;
    }
    !f.full && file.size() < f.max && !CLOSING.load(Ordering::SeqCst)
}
