//! ACPITRY.KMD: for writing drivers (docs/MODULES.md). Each word of its
//! arguments is an ACPI method to call, `PATH[,argument...]`, or `NAME*` to
//! list the objects with NAME in their path; the kernel log has what comes
//! back within a second. `MEM=address[+count]` reads 32-bit device registers
//! (hexadecimal):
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
        let Some(at) = w.strip_prefix("MEM=") else {
            rs2_ddk::acpi::try_method(w);
            continue;
        };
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
