//! ACPITRY.KMD: for writing drivers (docs/MODULES.md). Each word of its
//! arguments is an ACPI method to call, `PATH[,argument...]`, or `NAME*` to
//! list the objects with NAME in their path; the kernel log has what comes
//! back within a second. `MEM=address[+count]` reads 32-bit device registers
//! (hexadecimal), `MEM=address=value` writes one. `OFF=bus`
//! and `ON=bus` cut the power of the card on a PCI bus and give it back:
//!
//! ```text
//! KMOD LOAD C:\ACPITRY.KMD _SB_.PC00.LPCB.EC0_.BAT0._STA PXP*
//! ```
#![no_std]
#![no_main]

rs2_ddk::module! {
    name: "ACPI methods by hand",
    init: init,
    exit: exit,
}

fn init(args: &str) -> bool {
    for w in args.split_whitespace() {
        if let Some(bus) = w.strip_prefix("OFF=").and_then(|b| u8::from_str_radix(b, 16).ok()) {
            rs2_ddk::acpi::card_power(bus, false);
            continue;
        }
        if let Some(bus) = w.strip_prefix("ON=").and_then(|b| u8::from_str_radix(b, 16).ok()) {
            rs2_ddk::log!("acpitry: the card on bus {bus:x} is back: {}", rs2_ddk::acpi::card_power(bus, true));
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
    true
}

fn exit() {}
