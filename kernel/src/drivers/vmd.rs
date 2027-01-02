//! Intel's VMD: a controller in front of the processor's own PCIe ports
//! that hides them, and the SSDs behind them, from the system (many
//! laptops since 2020 have it on for Windows' RAID driver). rs2 has no
//! driver for it, so such an SSD is not seen.
//!
//! Its links still cost power: firmware leaves them without ASPM, and the
//! system is to turn it on (Linux's driver does, for these models). On a
//! Zenbook UX8402 L1 took the idle processor package from 4.6 W to 3.8 W
//! (2027-01-02); the L1.1 and L1.2 substates nothing more. Only link
//! control is written here; a driver that takes the SSD later finds
//! nothing changed that matters to it.

use super::pci::{self, Device};

/// Those whose firmware leaves the links to the system.
const MODELS: [u16; 6] = [0x467f, 0x7d0b, 0x9a0b, 0xa77f, 0xad0b, 0xb60b];

/// A function's configuration space in the controller's window.
struct Function(*mut u8);

impl Function {
    fn r(&self, off: u32) -> u32 {
        unsafe { (self.0.add(off as usize & 0xffc) as *const u32).read_volatile() }
    }

    fn w16(&self, off: u32, v: u16) {
        unsafe { (self.0.add(off as usize & 0xffe) as *mut u16).write_volatile(v) }
    }

    /// The PCI Express capability.
    fn pcie(&self) -> Option<u32> {
        if self.r(4) >> 16 & 0x10 == 0 {
            return None;
        }
        let mut p = self.r(0x34) & 0xfc;
        for _ in 0..48 {
            if p < 0x40 {
                return None;
            }
            let v = self.r(p);
            if v & 0xff == 0x10 {
                return Some(p);
            }
            p = v >> 8 & 0xfc;
        }
        None
    }
}

/// Let the links behind a VMD controller sleep (ASPM L1) where both ends
/// can. Once, from the ACPI thread.
pub fn idle_links() {
    for d in pci::enumerate() {
        if d.vendor == 0x8086 && MODELS.contains(&d.device) {
            links(&d);
        }
    }
}

fn links(d: &Device) {
    // Its memory decoded, and awake.
    let asleep = d.find_cap(1).is_some_and(|pm| d.read16(pm + 4) & 3 != 0);
    let window = d.bar(0);
    if d.read(4) & 2 == 0 || asleep || window == 0 {
        return;
    }
    // The first bus in the window.
    let first = match (d.read(0x40) & 1, d.read(0x44) >> 8 & 3) {
        (0, _) | (_, 0) => 0,
        (_, 1) => 128,
        (_, 2) => 224,
        _ => return,
    };
    let at = |bus: u32, dev: u32| Function(crate::mm::mmio::map(window + ((bus << 20 | dev << 15) as u64), 4096));
    for dev in 0..32 {
        let port = at(0, dev);
        if port.r(0) as u16 == 0xffff || port.r(8) >> 16 != 0x0604 {
            continue;
        }
        let bus = port.r(0x18) >> 8 & 0xff;
        // (The window has 32 buses.)
        if bus <= first || bus - first >= 32 {
            continue;
        }
        let Some(p) = port.pcie() else { continue };
        // The link is up.
        if port.r(p + 0x10) >> 29 & 1 == 0 {
            continue;
        }
        let end = at(bus - first, 0);
        if end.r(0) as u16 == 0xffff {
            continue;
        }
        let Some(e) = end.pcie() else { continue };
        let l1 = |f: &Function, c: u32| f.r(c + 0xc) >> 11 & 1 != 0;
        let id = end.r(0);
        if !l1(&port, p) || !l1(&end, e) {
            crate::println!("vmd {}: {:04x}:{:04x} behind it: no L1 on its link", d.bdf(), id as u16, id >> 16);
            continue;
        }
        // The end nearer the processor first.
        for (f, c) in [(&port, p), (&end, e)] {
            f.w16(c + 0x10, f.r(c + 0x10) as u16 & !3 | 2);
        }
        crate::println!("vmd {}: {:04x}:{:04x} behind it is not used: its link may sleep (L1)", d.bdf(), id as u16, id >> 16);
    }
}
