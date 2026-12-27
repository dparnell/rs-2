//! The IOMMU (Intel VT-d) for driver processes (docs/DRIVER-PROCESSES.md,
//! "Stage 5"): the devices of such a driver reach the memory it allocated for
//! DMA and nothing else, and a device that tries is the end of its driver.
//!
//! Nothing is switched on before a driver process is given a function, and
//! then only the unit that function is behind. All other functions there
//! pass through as before. A driver's domain maps its DMA pages at their
//! physical addresses, so drivers see no difference.
//!
//! Left alone, and the driver then runs as without an IOMMU: units the
//! firmware left on, units that cannot pass requests through, and functions
//! behind a conventional PCI bridge (they share its requester id). Not done:
//! AMD's IOMMU. `noiommu` keeps it all off.
//!
//! The unit's interrupts are remapped as well ([`interrupts`]), or a device
//! could still write a message that looks like any interrupt.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};

use crate::drivers::pci;
use crate::mm::phys::{self, phys_to_virt};
use crate::sync::SpinLock;
use crate::task::WaitQueue;

pub mod interrupts;

const PAGE: u64 = 4096;

// Registers.
const CAP: usize = 0x08;
const ECAP: usize = 0x10;
const GCMD: usize = 0x18;
const GSTS: usize = 0x1c;
const RTADDR: usize = 0x20;
const CCMD: usize = 0x28;
const FSTS: usize = 0x34;
const FECTL: usize = 0x38;
const FEDATA: usize = 0x3c;
const FEADDR: usize = 0x40;
const FEUADDR: usize = 0x44;

// GCMD and GSTS.
const TRANSLATE: u32 = 1 << 31;
const SET_ROOT: u32 = 1 << 30;
const FLUSH_WRITES: u32 = 1 << 27;
/// What a write to GCMD must repeat of GSTS (the others act once).
const KEEP: u32 = 0x96ff_ffff;

/// The domain of what passes through. (0 is reserved with caching mode.)
const PASS_ID: u64 = 1;

/// Context entry, low half: present, no fault reports, pass-through.
const PRESENT: u64 = 1;
const NO_REPORT: u64 = 2;
const PASS: u64 = 2 << 2;

/// A device scope: endpoint or bridge, where it is.
#[derive(Clone, Copy, Debug)]
struct Scope {
    bridge: bool,
    at: (u8, u8, u8),
}

struct Unit {
    regs: usize,
    phys: u64,
    all: bool,
    scopes: Vec<Scope>,
    /// The I/O APICs behind it: ACPI's id, requester id.
    pins: Vec<(u8, u16)>,
    cap: u64,
    ecap: u64,
    /// The root table; 0: not on.
    root: u64,
    /// The context table of all buses without a confined function.
    pass: u64,
    /// Those that have one: bus, context table.
    own: Vec<(u8, u64)>,
}

/// Memory the firmware uses with a device (RMRR): it stays mapped.
struct Reserved {
    base: u64,
    end: u64,
    scopes: Vec<Scope>,
}

struct State {
    /// The DMAR table was read.
    known: bool,
    /// Its flags allow remapping interrupts.
    remap: bool,
    units: Vec<Unit>,
    reserved: Vec<Reserved>,
}

static STATE: SpinLock<State> = SpinLock::new(State { known: false, remap: false, units: Vec::new(), reserved: Vec::new() });
static NEXT_ID: AtomicU32 = AtomicU32::new(PASS_ID as u32 + 1);
static FAULTS: AtomicU64 = AtomicU64::new(0);
static WAKE: WaitQueue = WaitQueue::new();

/// A driver's memory as its devices see it.
pub struct Domain {
    root: u64,
    levels: u32,
    id: u64,
    /// The pages of its tables, the root too.
    tables: Vec<u64>,
    /// Units (their index) that have a function of its.
    units: Vec<usize>,
}

fn flush(at: *const u8, bytes: usize) {
    fence(Ordering::SeqCst);
    for o in (0..bytes).step_by(64) {
        unsafe { core::arch::x86_64::_mm_clflush(at.add(o)) };
    }
    fence(Ordering::SeqCst);
}

/// Write an entry of a table the unit reads (whose reads may not see the
/// processor's caches).
fn put(table: u64, i: usize, v: u64) {
    let p = unsafe { (phys_to_virt(table) as *mut u64).add(i) };
    unsafe { p.write_volatile(v) };
    flush(p as *const u8, 8);
}

fn entry(table: u64, i: usize) -> u64 {
    unsafe { (phys_to_virt(table) as *const u64).add(i).read_volatile() }
}

fn new_table() -> Option<u64> {
    let t = phys::alloc()?;
    unsafe { core::ptr::write_bytes(phys_to_virt(t), 0, PAGE as usize) };
    flush(phys_to_virt(t), PAGE as usize);
    Some(t)
}

impl Unit {
    fn r32(&self, o: usize) -> u32 {
        unsafe { ((self.regs + o) as *const u32).read_volatile() }
    }
    fn w32(&self, o: usize, v: u32) {
        unsafe { ((self.regs + o) as *mut u32).write_volatile(v) }
    }
    fn r64(&self, o: usize) -> u64 {
        unsafe { ((self.regs + o) as *const u64).read_volatile() }
    }
    fn w64(&self, o: usize, v: u64) {
        unsafe { ((self.regs + o) as *mut u64).write_volatile(v) }
    }

    fn until(&self, what: &str, done: impl Fn() -> bool) -> bool {
        let end = crate::arch::rdtsc() + 100 * crate::rtc::tsc_per_ms();
        while !done() {
            if crate::arch::rdtsc() > end {
                crate::println!("iommu {:#x}: {what} does not finish", self.phys);
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }

    fn command(&self, bit: u32, what: &str) -> bool {
        self.w32(GCMD, self.r32(GSTS) & KEEP | bit);
        let acked = if bit == FLUSH_WRITES { 0 } else { bit };
        self.until(what, || self.r32(GSTS) & bit == acked)
    }

    /// Clear bits of GCMD.
    fn stop(&self, bits: u32, what: &str) -> bool {
        self.w32(GCMD, self.r32(GSTS) & KEEP & !bits);
        self.until(what, || self.r32(GSTS) & bits == 0)
    }

    /// Forget all it has cached of the tables.
    fn forget(&self) -> bool {
        if self.cap >> 4 & 1 != 0 && !self.command(FLUSH_WRITES, "flushing writes") {
            return false;
        }
        if let Some(ok) = interrupts::submit(self.phys, &[interrupts::FORGET_CONTEXTS, interrupts::forget_pages(None)]) {
            return ok;
        }
        self.w64(CCMD, 1 << 63 | 1 << 61);
        self.until("forgetting contexts", || self.r64(CCMD) >> 63 == 0) && self.forget_pages(None)
    }

    /// Forget the translations of a domain, or of all.
    fn forget_pages(&self, domain: Option<u64>) -> bool {
        if let Some(ok) = interrupts::submit(self.phys, &[interrupts::forget_pages(domain)]) {
            return ok;
        }
        let at = (self.ecap >> 8 & 0x3ff) as usize * 16 + 8;
        // Drain reads and writes under way.
        let how = domain.map_or(1 << 60, |id| 2 << 60 | id << 32);
        self.w64(at, 1 << 63 | how | 3 << 48);
        self.until("forgetting translations", || self.r64(at) >> 63 == 0)
    }

    /// Why it cannot be used, if so.
    fn unfit(&self) -> Option<&'static str> {
        if self.ecap >> 6 & 1 == 0 {
            Some("it cannot pass requests through")
        } else if self.levels().is_none() {
            Some("no page tables of four or three levels")
        } else if self.root == 0 && self.r32(GSTS) & TRANSLATE != 0 {
            Some("the firmware uses it")
        } else {
            None
        }
    }

    fn levels(&self) -> Option<u32> {
        match self.cap >> 8 & 0x1f {
            s if s & 4 != 0 => Some(4),
            s if s & 2 != 0 => Some(3),
            _ => None,
        }
    }

    /// Low and high half of the entry of what passes through.
    fn passing(&self) -> (u64, u64) {
        (PRESENT | PASS, PASS_ID << 8 | (self.levels().unwrap_or(4) - 2) as u64)
    }

    /// Translate from now on, everything passing through.
    fn start(&mut self) -> bool {
        if self.root != 0 {
            return true;
        }
        let (Some(root), Some(pass)) = (new_table(), new_table()) else { return false };
        let (lo, hi) = self.passing();
        for i in 0..256 {
            put(pass, i * 2 + 1, hi);
            put(pass, i * 2, lo);
            put(root, i * 2, pass | PRESENT);
        }
        self.w64(RTADDR, root);
        if !self.command(SET_ROOT, "setting the root table") || !self.forget() {
            return false;
        }
        self.clear_faults(|_, _, _, _| ());
        if let Some(v) = crate::msi::alloc(|_| WAKE.wake_all(), 0) {
            let apic = crate::msi::destination(v).unwrap_or(0);
            self.w32(FEDATA, v as u32);
            self.w32(FEADDR, 0xfee0_0000 | (apic & 0xff) << 12);
            self.w32(FEUADDR, apic & 0xffff_ff00);
            self.w32(FECTL, 0);
        }
        // (Once set, the hardware has these tables whatever happens.)
        (self.root, self.pass) = (root, pass);
        self.command(TRANSLATE, "switching on")
    }

    /// The context table of `bus`, its own if `own`.
    fn contexts(&mut self, bus: u8) -> Option<u64> {
        if let Some(x) = self.own.iter().find(|x| x.0 == bus) {
            return Some(x.1);
        }
        let t = new_table()?;
        (0..512).for_each(|i| put(t, i, entry(self.pass, i)));
        put(self.root, bus as usize * 2, t | PRESENT);
        self.own.push((bus, t));
        Some(t)
    }

    /// Set the context entry of a function.
    fn set(&mut self, f: (u8, u8, u8), v: (u64, u64)) -> bool {
        let Some(t) = self.contexts(f.0) else { return false };
        let i = (f.1 as usize * 8 + f.2 as usize) * 2;
        // Never half of one and half of the other.
        put(t, i, 0);
        self.forget();
        put(t, i + 1, v.1);
        put(t, i, v.0);
        self.forget()
    }

    /// Take the fault records: (requester, address, whether it was a read,
    /// reason). From reason 20h on it was an interrupt, and the address is
    /// the index of its entry.
    fn clear_faults(&self, mut f: impl FnMut(u16, u64, bool, u8)) {
        let at = (self.cap >> 24 & 0x3ff) as usize * 16;
        for i in 0..(self.cap >> 40 & 0xff) as usize + 1 {
            let (lo, hi) = (self.r64(at + i * 16), self.r64(at + i * 16 + 8));
            if hi >> 63 != 0 {
                self.w64(at + i * 16 + 8, 1 << 63);
                let why = (hi >> 32) as u8;
                f(hi as u16, if why < 0x20 { lo & !0xfff } else { lo >> 48 }, hi >> 62 & 1 != 0, why);
            }
        }
        // Overflow and the like.
        self.w32(FSTS, self.r32(FSTS) & 0x7f);
    }
}

fn covers(s: &Scope, f: &pci::Device) -> bool {
    if (f.bus, f.dev, f.func) == s.at {
        return true;
    }
    let buses = pci::read32(s.at.0, s.at.1, s.at.2, 0x18);
    s.bridge && f.bus >= (buses >> 8) as u8 && f.bus <= (buses >> 16) as u8
}

/// Whether requests of `f` carry its own id: every bridge above it is a
/// PCI Express one.
fn own_id(f: &pci::Device) -> bool {
    pci::enumerate().iter().filter(|b| b.read(0x0c) >> 16 & 0x7f == 1).all(|b| {
        let buses = b.read(0x18);
        let above = f.bus >= (buses >> 8) as u8 && f.bus <= (buses >> 16) as u8;
        !above || b.find_cap(0x10).is_some_and(|c| matches!(b.read(c) >> 20 & 0xf, 4..=6))
    })
}

/// The I/O APICs among the device scopes from `o` to `end`.
fn pins(t: &[u8], mut o: usize, end: usize) -> Vec<(u8, u16)> {
    let mut v = Vec::new();
    while o + 8 <= end && t[o + 1] >= 8 && o + t[o + 1] as usize <= end {
        if t[o] == 3 {
            v.push((t[o + 4], (t[o + 5] as u16) << 8 | (t[o + 6] as u16) << 3 | t[o + 7] as u16));
        }
        o += t[o + 1] as usize;
    }
    v
}

/// Device scopes from `o` to `end` of the DMAR table.
fn scopes(t: &[u8], mut o: usize, end: usize) -> Vec<Scope> {
    let mut v = Vec::new();
    while o + 8 <= end {
        let (kind, len) = (t[o], t[o + 1] as usize);
        if len < 8 || o + len > end {
            break;
        }
        if kind == 1 || kind == 2 {
            let mut at = (t[o + 5], t[o + 6], t[o + 7]);
            for p in t[o + 8..o + len].chunks_exact(2) {
                at = ((pci::read32(at.0, at.1, at.2, 0x18) >> 8) as u8, p[0], p[1]);
            }
            v.push(Scope { bridge: kind == 2, at });
        }
        o += len;
    }
    v
}

fn read_table() -> State {
    let mut s = State { known: true, remap: false, units: Vec::new(), reserved: Vec::new() };
    let Some(t) = crate::acpi::info().and_then(|i| i.dmar) else { return s };
    if crate::boot_info().cmdline().split_whitespace().any(|w| w == "noiommu") {
        return s;
    }
    let t: &[u8] = unsafe { core::slice::from_raw_parts(phys_to_virt(t.0), t.1) };
    let u16_at = |o: usize| u16::from_le_bytes([t[o], t[o + 1]]);
    let u64_at = |o: usize| u64::from_le_bytes(t[o..o + 8].try_into().unwrap());
    s.remap = t[37] & 1 != 0;
    let mut o = 48;
    while o + 4 <= t.len() {
        let (kind, len) = (u16_at(o), u16_at(o + 2) as usize);
        if len < 4 || o + len > t.len() {
            break;
        }
        // (Segment 0 only.)
        if kind == 0 && len >= 16 && u16_at(o + 6) == 0 {
            let phys = u64_at(o + 8);
            let mut u = Unit { regs: crate::mm::mmio::map(phys, PAGE) as usize, phys, all: t[o + 4] & 1 != 0, scopes: scopes(t, o + 16, o + len), pins: pins(t, o + 16, o + len), cap: 0, ecap: 0, root: 0, pass: 0, own: Vec::new() };
            (u.cap, u.ecap) = (u.r64(CAP), u.r64(ECAP));
            if u.cap != u64::MAX && u.cap != 0 {
                // Its fault records and translation registers lie behind.
                let records = (u.cap >> 24 & 0x3ff) * 16 + ((u.cap >> 40 & 0xff) + 1) * 16;
                let size = records.max((u.ecap >> 8 & 0x3ff) * 16 + 16).next_multiple_of(PAGE);
                if size > PAGE {
                    u.regs = crate::mm::mmio::map(phys, size) as usize;
                }
                s.units.push(u);
            }
        }
        if kind == 1 && len >= 24 && u16_at(o + 6) == 0 {
            s.reserved.push(Reserved { base: u64_at(o + 8), end: u64_at(o + 16), scopes: scopes(t, o + 24, o + len) });
        }
        o += len;
    }
    crate::println!("iommu: {} unit(s), {} reserved range(s)", s.units.len(), s.reserved.len());
    s
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    // (Read before the lock: it maps memory and prints.)
    if !STATE.lock().known {
        let s = read_table();
        let mut g = STATE.lock();
        if !g.known {
            let watch = !s.units.is_empty();
            *g = s;
            drop(g);
            if watch {
                crate::task::kthread::spawn("iommu", watcher);
            }
        }
    }
    f(&mut STATE.lock())
}

/// Give `f` to `domain`, made if there is none yet with `dma` (address,
/// size) in it. Ok: whether it is confined now; Err: why it is not though
/// there is an IOMMU.
pub fn confine(domain: &mut Option<Domain>, f: &pci::Device, dma: &[(u64, u64)]) -> Result<bool, String> {
    let own = own_id(f);
    with(|s| {
        if s.units.is_empty() {
            return Ok(false);
        }
        let i = interrupts::unit_of(s.units.iter().map(|u| (u.all, &u.scopes[..])), f);
        let Some(i) = i else { return Err(String::from("no unit covers it")) };
        let u = &mut s.units[i];
        if let Some(why) = u.unfit() {
            return Err(String::from(why));
        }
        if !own {
            return Err(String::from("it is behind a conventional PCI bridge"));
        }
        let levels = u.levels().unwrap();
        if domain.is_none() {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) as u64;
            let Some(root) = new_table() else { return Err(String::from("no memory")) };
            let mut d = Domain { root, levels, id, tables: alloc::vec![root], units: Vec::new() };
            if !dma.iter().all(|&(at, n)| d.enter(at, n, 3)) {
                d.free();
                return Err(String::from("no memory"));
            }
            *domain = Some(d);
        }
        let d = domain.as_mut().unwrap();
        // How many domains it can tell apart.
        if d.levels != levels || d.id >= 1 << (4 + 2 * (u.cap & 7)) {
            return Err(String::from("it cannot have this driver's domain"));
        }
        for r in s.reserved.iter().filter(|r| r.scopes.iter().any(|c| covers(c, f)) && r.end > r.base) {
            if !d.enter(r.base, r.end - r.base + 1, 3) {
                return Err(String::from("no memory"));
            }
        }
        let first = u.root == 0;
        if !u.start() {
            return Err(String::from("it does not answer"));
        }
        if first {
            let phys = u.phys;
            match interrupts::start(&s.units, i, s.remap) {
                Ok(()) => crate::println!("iommu {phys:#x}: on, interrupts are remapped"),
                Err(why) => crate::println!("iommu {phys:#x}: on, interrupts are not remapped: {why}"),
            }
        }
        let u = &mut s.units[i];
        if !u.set((f.bus, f.dev, f.func), (d.root | PRESENT, d.id << 8 | (levels - 2) as u64)) {
            return Err(String::from("it does not answer"));
        }
        if !d.units.contains(&i) {
            d.units.push(i);
        }
        Ok(true)
    })
}

/// Let `f` pass through again.
pub fn release(f: &pci::Device) {
    let at = (f.bus, f.dev, f.func);
    with(|s| {
        for u in s.units.iter_mut().filter(|u| u.own.iter().any(|o| o.0 == f.bus)) {
            let v = u.passing();
            u.set(at, v);
        }
    });
}

impl Domain {
    /// Enter pages into the tables with these rights (0: none).
    fn enter(&mut self, at: u64, bytes: u64, rights: u64) -> bool {
        let mut page = at & !(PAGE - 1);
        while page < at + bytes {
            let mut t = self.root;
            for level in (1..self.levels).rev() {
                let i = (page >> (12 + 9 * level) & 511) as usize;
                let e = entry(t, i);
                t = if e & 3 != 0 {
                    e & 0x000f_ffff_ffff_f000
                } else if rights == 0 {
                    break;
                } else {
                    let Some(n) = new_table() else { return false };
                    self.tables.push(n);
                    put(t, i, n | 3);
                    n
                };
                if level == 1 {
                    put(t, (page >> 12 & 511) as usize, if rights == 0 { 0 } else { page | rights });
                }
            }
            page += PAGE;
        }
        true
    }

    fn forget(&self) {
        if self.units.is_empty() {
            return;
        }
        with(|s| {
            for &i in &self.units {
                let u = &s.units[i];
                if u.cap >> 4 & 1 != 0 {
                    u.command(FLUSH_WRITES, "flushing writes");
                }
                u.forget_pages(Some(self.id));
            }
        });
    }

    /// Its devices may use this memory.
    pub fn map(&mut self, at: u64, bytes: u64) -> bool {
        let ok = self.enter(at, bytes, 3);
        self.forget();
        ok
    }

    /// They may not any more, and none does when this returns.
    pub fn unmap(&mut self, at: u64, bytes: u64) {
        self.enter(at, bytes, 0);
        self.forget();
    }

    /// Free it: no function is in it any more ([`release`]).
    pub fn free(self) {
        self.forget();
        self.tables.iter().for_each(|&t| phys::free(t));
    }
}

/// The thread that hears of faults, and ends the drivers they are of.
fn watcher() {
    loop {
        // (Without an interrupt it looks by itself.)
        WAKE.wait_uninterruptible_until(crate::irq::ticks() + crate::irq::HZ / 2, || STATE.lock().units.iter().any(|u| u.root != 0 && u.r32(FSTS) & 3 != 0));
        let mut seen: Vec<(u16, u64, bool, u8)> = Vec::new();
        with(|s| {
            for u in s.units.iter_mut().filter(|u| u.root != 0) {
                let from = seen.len();
                u.clear_faults(|id, at, read, why| {
                    if seen.len() < 64 {
                        seen.push((id, at, read, why));
                    }
                });
                // One is enough: no more reports of that function's.
                for &(id, ..) in &seen[from..] {
                    if let Some(&(_, t)) = u.own.iter().find(|o| o.0 == (id >> 8) as u8) {
                        let i = (id & 0xff) as usize * 2;
                        put(t, i, entry(t, i) | NO_REPORT);
                    }
                }
                if seen.len() > from {
                    u.forget();
                }
            }
        });
        let mut told: Vec<u16> = Vec::new();
        for (id, at, read, why) in seen {
            FAULTS.fetch_add(1, Ordering::Relaxed);
            if told.contains(&id) {
                continue;
            }
            told.push(id);
            let bdf = rs2_ddk::process::bdf((id >> 8) as u8, (id >> 3) as u8 & 31, id as u8 & 7);
            crate::drvproc::dma_fault(bdf, at, read, why);
        }
        crate::task::sched::sleep_ms(5);
    }
}
