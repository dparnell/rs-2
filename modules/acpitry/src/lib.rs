//! ACPITRY.KMD: for writing drivers (docs/MODULES.md). Each word of its
//! arguments is an ACPI method to call, `PATH[,argument...]`, or `NAME*` to
//! list the objects with NAME in their path; the kernel log has what comes
//! back within a second. `MEM=address[+count]` reads 32-bit device registers
//! (hexadecimal), `MEM=address=value` writes one. `OFF=bus`
//! and `ON=bus` cut the power of the card on a PCI bus and give it back:
//!
//! `IN1=port`, `IN2=`, `IN4=` read a port of that many bytes, and
//! `OUT2=port=value` writes one. `TABLES` has the kernel log where the
//! firmware's ACPI tables are; `DUMP=address+length` (of one of those, and
//! of nothing else: a wrong address ends rs2) puts them, one behind the
//! other, in `\DEV\ACPI$` to be copied to a file. `WAIT=ms` waits.
//! `IDLE[,nap[,demotion[,package[,depth]]]]` logs how deeply the processor
//! sleeps, after setting the boot CPU's longest sleep in ticks, whether CPUs
//! and the package may choose lighter states than asked for (0: not), and
//! the deepest C-state to ask for (`kernel/src/cpupower.rs`).
//!
//! ```text
//! KMOD LOAD C:\ACPITRY.KMD _SB_.PC00.LPCB.EC0_.BAT0._STA PXP*
//! ```
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use rs2_ddk::sync::SpinLock;

rs2_ddk::module! {
    name: "ACPI methods by hand",
    init: init,
    exit: exit,
}

fn init(args: &str) -> bool {
    let mut all = Vec::new();
    for w in args.split_whitespace() {
        if let Some(bus) = w.strip_prefix("OFF=").and_then(|b| u8::from_str_radix(b, 16).ok()) {
            rs2_ddk::acpi::card_power(bus, false);
            continue;
        }
        if let Some(bus) = w.strip_prefix("ON=").and_then(|b| u8::from_str_radix(b, 16).ok()) {
            rs2_ddk::log!("acpitry: the card on bus {bus:x} is back: {}", rs2_ddk::acpi::card_power(bus, true));
            continue;
        }
        if let Some((at, n)) = w.strip_prefix("DUMP=").and_then(|d| d.split_once('+')) {
            let (Ok(at), Ok(n)) = (u64::from_str_radix(at, 16), usize::from_str_radix(n, 16)) else { continue };
            // SAFETY: a table whose place and size the kernel gave.
            let t = unsafe { core::slice::from_raw_parts(rs2_ddk::sys::ddk_phys_to_virt(at), n.min(8 << 20)) };
            all.extend_from_slice(t);
            continue;
        }
        if let Some(ms) = w.strip_prefix("WAIT=").and_then(|n| n.parse().ok()) {
            rs2_ddk::time::sleep_ms(ms);
            continue;
        }
        if let Some(rest) = w.strip_prefix("IN").or_else(|| w.strip_prefix("OUT")) {
            port(rest);
            continue;
        }
        let Some(at) = w.strip_prefix("MEM=") else {
            rs2_ddk::acpi::try_method(w);
            continue;
        };
        if let Some((at, v)) = at.split_once('=') {
            let (Ok(at), Ok(v)) = (u64::from_str_radix(at, 16), u32::from_str_radix(v, 16)) else { continue };
            let p = rs2_ddk::mmio_map(at & !0xfff, 4096);
            unsafe { (p.add((at & 0xffc) as usize) as *mut u32).write_volatile(v) };
            rs2_ddk::log!("acpitry: {at:#x} set to {v:#010x}");
            continue;
        }
        let (at, n) = at.split_once('+').unwrap_or((at, "1"));
        let (Ok(at), Ok(n)) = (u64::from_str_radix(at, 16), u64::from_str_radix(n, 16)) else { continue };
        let p = rs2_ddk::mmio_map(at & !0xfff, ((at & 0xfff) + n * 4).next_multiple_of(4096));
        for i in 0..n.min(256) {
            let v = unsafe { (p.add((at & 0xffc) as usize + i as usize * 4) as *const u32).read_volatile() };
            rs2_ddk::log!("acpitry: {:#x}: {v:#010x}", (at & !3) + i * 4);
        }
    }
    if !all.is_empty() {
        rs2_ddk::log!("acpitry: {} bytes in \\DEV\\ACPI$", all.len());
        rs2_ddk::chardev::register("ACPI$", Tables(SpinLock::new((all, 0))));
    }
    true
}

fn exit() {}

/// `SIZE=port[=value]`.
fn port(w: &str) {
    let mut parts = w.split('=');
    let size = parts.next().unwrap_or("");
    let Some(port) = parts.next().and_then(|p| u16::from_str_radix(p, 16).ok()) else { return };
    let value = parts.next().and_then(|v| u32::from_str_radix(v, 16).ok());
    let mut v = value.unwrap_or(0);
    // SAFETY: as safe as whoever types it is careful.
    unsafe {
        use core::arch::asm;
        match (size, value.is_some()) {
            ("1", true) => asm!("out dx, al", in("dx") port, in("al") v as u8),
            ("2", true) => asm!("out dx, ax", in("dx") port, in("ax") v as u16),
            ("4", true) => asm!("out dx, eax", in("dx") port, in("eax") v),
            ("1", false) => asm!("in al, dx", in("dx") port, inout("eax") v),
            ("2", false) => asm!("in ax, dx", in("dx") port, inout("eax") v),
            ("4", false) => asm!("in eax, dx", in("dx") port, inout("eax") v),
            _ => return,
        }
    }
    rs2_ddk::log!("acpitry: port {port:#x}{} {v:#x}", if value.is_some() { " set to" } else { ":" });
}

struct Tables(SpinLock<(Vec<u8>, usize)>);

impl rs2_ddk::chardev::CharDevice for Tables {
    const READ: bool = true;
    fn ioctl(&self, _io: &mut rs2_ddk::chardev::Ioctl) -> Result<(), u32> {
        Err(1)
    }
    fn read(&self, buf: &mut [u8]) -> Result<usize, u32> {
        let mut g = self.0.lock();
        let (all, at) = &mut *g;
        let n = buf.len().min(all.len() - *at);
        buf[..n].copy_from_slice(&all[*at..*at + n]);
        *at += n;
        Ok(n)
    }
}
