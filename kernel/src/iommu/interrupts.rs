//! Interrupt remapping (VT-d chapter 5): an interrupt message names an entry
//! of a table, which says the vector and the processor, and whose request it
//! must be. Without it any device can write a message that looks like any
//! interrupt.
//!
//! There is one table for all units, and an entry's index is its vector. A
//! message's data stays the vector: the hardware does not look at it, so
//! changing between the two formats is one write of the address (or of the
//! upper half of an I/O APIC entry), and none is lost on the way.
//!
//! It is switched on for a unit together with its translation. From then on
//! the unit refuses messages of the old format, so all devices behind it,
//! the kernel's too, are changed over ([`switch_over`]).
//!
//! Interrupts are delivered as before, to 8 bit APIC ids ("extended
//! interrupt mode" stays off). `nointremap` keeps remapping off.
//!
//! Locks: `REMAP` is taken last, after `STATE`, `msi`'s and the I/O APIC's.

use super::*;

const IQH: usize = 0x80;
const IQT: usize = 0x88;
const IQA: usize = 0x90;
const IRTA: usize = 0xb8;

const QUEUED: u32 = 1 << 26;
const REMAPS: u32 = 1 << 25;
const SET_TABLE: u32 = 1 << 24;
/// Messages of the old format pass.
const OLD_PASS: u32 = 1 << 23;

/// Descriptors of the invalidation queue.
pub const FORGET_CONTEXTS: (u64, u64) = (1 | 1 << 4, 0);
const FORGET_ENTRIES: (u64, u64) = (4, 0);

/// Forget the translations of a domain, or of all; reads and writes under
/// way are waited for.
pub fn forget_pages(domain: Option<u64>) -> (u64, u64) {
    (2 | 3 << 6 | domain.map_or(1 << 4, |id| 2 << 4 | id << 16), 0)
}

fn forget_entry(i: usize) -> (u64, u64) {
    (4 | 1 << 4 | (i as u64) << 32, 0)
}

/// A unit's invalidation queue: with remapping the registers for it cannot
/// be used.
struct Queue {
    /// The unit: its registers' address, and where they are mapped.
    phys: u64,
    regs: usize,
    /// 256 descriptors.
    ring: u64,
    tail: usize,
    /// Where it says how far it is.
    status: u64,
    count: u32,
    /// Its interrupts are remapped.
    remaps: bool,
}

struct Remap {
    /// 256 entries of 16 bytes; 0: none yet.
    table: u64,
    queues: Vec<Queue>,
    /// Every unit: its address, whether it has all that no other names, what
    /// it names.
    places: Vec<(u64, bool, Vec<Scope>)>,
    /// The I/O APIC: its unit, the id its requests carry.
    pins: Option<(u64, u16)>,
    bridges: Vec<pci::Device>,
}

static REMAP: SpinLock<Remap> = SpinLock::new(Remap { table: 0, queues: Vec::new(), places: Vec::new(), pins: None, bridges: Vec::new() });

impl Queue {
    fn submit(&mut self, what: &[(u64, u64)]) -> bool {
        self.count += 1;
        // Last: write `count` to `status` when all before it is done.
        let wait = (5 | 1 << 5 | (self.count as u64) << 32, self.status);
        for d in what.iter().chain([&wait]) {
            put(self.ring, self.tail * 2, d.0);
            put(self.ring, self.tail * 2 + 1, d.1);
            self.tail = (self.tail + 1) % 256;
        }
        let end = crate::arch::rdtsc() + 100 * crate::rtc::tsc_per_ms();
        unsafe { ((self.regs + IQT) as *mut u64).write_volatile((self.tail as u64) << 4) };
        let p = phys_to_virt(self.status) as *const u32;
        while unsafe { p.read_volatile() } != self.count {
            if crate::arch::rdtsc() > end {
                let (head, faults) = unsafe { (((self.regs + IQH) as *const u64).read_volatile(), ((self.regs + FSTS) as *const u32).read_volatile()) };
                crate::println!("iommu {:#x}: the invalidation queue does not finish (head {head:#x}, tail {:#x}, faults {faults:#x})", self.phys, self.tail << 4);
                return false;
            }
            flush(p as *const u8, 4);
            core::hint::spin_loop();
        }
        true
    }
}

/// Have the unit at `phys` do these. None: it has no queue.
pub fn submit(phys: u64, what: &[(u64, u64)]) -> Option<bool> {
    REMAP.lock().queues.iter_mut().find(|q| q.phys == phys).map(|q| q.submit(what))
}

/// The scopes among which `f` is the one of its unit.
pub fn unit_of<'a>(units: impl Iterator<Item = (bool, &'a [Scope])> + Clone, f: &pci::Device) -> Option<usize> {
    units.clone().position(|u| u.1.iter().any(|c| covers(c, f))).or_else(|| units.clone().position(|u| u.0))
}

impl Remap {
    fn remaps(&self, phys: u64) -> bool {
        self.queues.iter().any(|q| q.phys == phys && q.remaps)
    }

    /// Whose requests the messages of `f` are: the entry's upper half.
    fn source(&self, f: &pci::Device) -> u64 {
        let id = |bus: u8, dev: u8, func: u8| (bus as u64) << 8 | (dev as u64) << 3 | func as u64;
        // A bridge to a conventional bus speaks for what is behind it: the
        // one nearest to the processor.
        let mut top: Option<(u8, u64)> = None;
        for b in &self.bridges {
            let buses = b.read(0x18);
            let (first, last) = ((buses >> 8) as u8, (buses >> 16) as u8);
            if first == 0 || f.bus < first || f.bus > last || top.is_some_and(|t| t.0 <= first) {
                continue;
            }
            match b.find_cap(0x10).map(|c| b.read(c) >> 20 & 0xf) {
                Some(4..=6) => {}
                // From PCI Express: as something on its bus. (2: any of
                // these buses.)
                Some(7) => top = Some((first, 2 << 18 | (first as u64) << 8 | first as u64)),
                _ => top = Some((first, 1 << 18 | id(b.bus, b.dev, b.func))),
            }
        }
        top.map_or(1 << 18 | id(f.bus, f.dev, f.func), |t| t.1)
    }

    fn set(&mut self, vector: u8, low: u64, high: u64) {
        let i = vector as usize * 2;
        let old = (entry(self.table, i), entry(self.table, i + 1));
        if old == (low, high) {
            return;
        }
        if old.1 != high {
            // Never half of one and half of the other.
            put(self.table, i, 0);
            put(self.table, i + 1, high);
        }
        put(self.table, i, low);
        for q in self.queues.iter_mut().filter(|q| q.remaps) {
            q.submit(&[forget_entry(vector as usize)]);
        }
    }
}

/// An entry's lower half: present, fixed delivery to one processor.
fn target(vector: u8, apic: u32, level: bool) -> u64 {
    1 | (level as u64) << 4 | (vector as u64) << 16 | (apic as u64 & 0xff) << 40
}

/// The address `f` is to write to for `vector` on the processor `apic`.
pub fn message(f: &pci::Device, vector: u8, apic: u32) -> u64 {
    let mut r = REMAP.lock();
    if r.table != 0
        && let Some(i) = unit_of(r.places.iter().map(|p| (p.1, &p.2[..])), f)
        && r.remaps(r.places[i].0)
    {
        let source = r.source(f);
        r.set(vector, target(vector, apic, false), source);
        return 0xfee0_0000 | (vector as u64) << 5 | 1 << 4;
    }
    0xfee0_0000 | (apic as u64 & 0xff) << 12
}

/// The upper half of the I/O APIC's entry for `vector` on `apic`.
pub fn pin(vector: u8, apic: u32, level: bool) -> u32 {
    let mut r = REMAP.lock();
    if let Some((unit, id)) = r.pins
        && r.remaps(unit)
    {
        r.set(vector, target(vector, apic, level), 1 << 18 | id as u64);
        return (vector as u32) << 17 | 1 << 16;
    }
    apic << 24
}

/// `vector` is nobody's any more. (Its device's last message has arrived.)
pub fn forget_vector(vector: u8) {
    let mut r = REMAP.lock();
    if r.table != 0 {
        r.set(vector, 0, 0);
    }
}

/// Have the messages of all devices behind the unit remapped. Err: why not;
/// they pass as before.
pub fn start(units: &[Unit], i: usize, allowed: bool) -> Result<(), &'static str> {
    let u = &units[i];
    if !allowed {
        return Err("the firmware's table says no");
    }
    if crate::boot_info().cmdline().split_whitespace().any(|w| w == "nointremap") {
        return Err("nointremap");
    }
    if u.ecap >> 3 & 1 == 0 || u.ecap >> 1 & 1 == 0 {
        return Err("it cannot");
    }
    if u.r32(GSTS) & REMAPS != 0 {
        return Err("the firmware does it");
    }
    // Every I/O APIC must be somewhere, or its interrupts would be lost.
    let info = crate::acpi::info().ok_or("no ACPI")?;
    let find = |id: u8| units.iter().find_map(|u| u.pins.iter().find(|p| p.0 == id).map(|p| (u.phys, p.1)));
    if !info.ioapics.iter().all(|a| find(a.id).is_some()) {
        return Err("the firmware does not say where the I/O APIC is");
    }
    let bridges = pci::enumerate().into_iter().filter(|b| b.read(0x0c) >> 16 & 0x7f == 1).collect();
    let (ring, status) = (new_table().ok_or("no memory")?, new_table().ok_or("no memory")?);
    let table = {
        let mut r = REMAP.lock();
        if r.table == 0 {
            r.table = new_table().ok_or("no memory")?;
            r.places = units.iter().map(|u| (u.phys, u.all, u.scopes.clone())).collect();
            // (The kernel drives the first only.)
            r.pins = info.ioapics.first().and_then(|a| find(a.id));
        }
        r.bridges = bridges;
        r.table
    };
    // The queue first. (The firmware may have left its own.)
    if u.r32(GSTS) & QUEUED != 0 && !(u.until("the firmware's queue", || u.r64(IQH) == u.r64(IQT)) && u.stop(QUEUED, "switching the queue off")) {
        return Err("it does not answer");
    }
    u.w64(IQT, 0);
    u.w64(IQA, ring);
    if !u.command(QUEUED, "switching the queue on") {
        return Err("it does not answer");
    }
    REMAP.lock().queues.push(Queue { phys: u.phys, regs: u.regs, ring, tail: 0, status, count: 0, remaps: false });
    // 256 entries: 2 to the power of 7 + 1.
    u.w64(IRTA, table | 7);
    if !u.command(SET_TABLE, "setting the interrupt table") || submit(u.phys, &[FORGET_ENTRIES]) != Some(true) {
        return Err("it does not answer");
    }
    // The old format passes until all have changed over. (QEMU does not know
    // this bit. The change takes microseconds: go on without.)
    u.w32(GCMD, u.r32(GSTS) & KEEP | OLD_PASS);
    let end = crate::arch::rdtsc() + crate::rtc::tsc_per_ms();
    while u.r32(GSTS) & OLD_PASS == 0 && crate::arch::rdtsc() < end {
        core::hint::spin_loop();
    }
    if !u.command(REMAPS, "remapping interrupts") {
        u.stop(REMAPS | OLD_PASS, "switching remapping off");
        return Err("it does not answer");
    }
    REMAP.lock().queues.iter_mut().filter(|q| q.phys == u.phys).for_each(|q| q.remaps = true);
    switch_over();
    if !u.stop(OLD_PASS, "refusing old messages") {
        return Err("it lets old messages pass");
    }
    Ok(())
}

fn switch_over() {
    crate::msi::rewrite();
    crate::apic::rewrite_pins();
}
