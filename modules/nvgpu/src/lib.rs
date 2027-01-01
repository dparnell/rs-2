//! NVIDIA GPUs with a GSP as a loadable module, `NVGPU.KMD`
//! (docs/NVIDIA.md). Stage 1: look at the card and write what the next
//! stages need to know in the log (the chip, its own start-up, the memory,
//! the VBIOS and FWSEC in it). Nothing on the card is changed, but for
//! one bit put back at once when the VBIOS is hidden ([`flash`]); the
//! screen stays the firmware's.
//!
//! `nvgsp` on the kernel command line also starts GSP-RM on an Ada or a
//! Blackwell card ([`gsp`]), and the card then runs programs' Vulkan ([`card`]).
//! With `nvcopy` too its engines are tried out before ([`trial`]), and
//! with `nvfault` a page fault is one of the trials.
//! A monitor on the card is the screen ([`screen`]) if the firmware's
//! screen is this card's, or with `nvdisplay`; `nvdisplay=1920x1080` sends
//! that to the HDMI output with no monitor there, for tests.
//!
//! Without `nvgsp` nothing uses the card, and where the firmware can cut
//! its power it does ([`rest`]), unless `nvpower` is on the command line.
//!
//! `nvgputest` runs the same code on two made-up cards in memory when the
//! module loads (no emulator has one of these GPUs); with `nvgsp` the first
//! is started too, which must fail in good order. `nonvgpu` on the kernel
//! command line, or `rs2nomod=NVGPU.KMD`, leaves the card alone.

#![no_std]

extern crate alloc;

mod card;
mod disp;
mod gsp;
mod screen;
mod trial;

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use nvhw::chip::{self, BootPath, Family};
use nvhw::vbios::{self, Vbios};
use nvhw::{is_error, layout};
use rs2_ddk::{log, pci, PciMatch};

rs2_ddk::module! {
    name: "NVIDIA graphics",
    init: init,
    // Display controllers: VGA (3/0) and 3D without a screen (3/2).
    pci: [
        PciMatch { vendor: 0x10de, device: PciMatch::ANY, class: 3, subclass: 0, progif: 0, class_mask: 1 },
    ],
    probe: probe,
    exit: exit,
}

/// How much of BAR 0 the driver uses.
const BAR0_SIZE: u64 = 16 << 20;
/// The PCI command register's memory decoding.
const MEMORY: u16 = 2;
/// Configuration register with the flash's shadow (bit 0), before Blackwell.
const ROM_SHADOW: u8 = 0x50;

#[derive(Clone, Copy)]
struct Mmio(*mut u8);

// SAFETY: a mapping of registers, good on every thread.
unsafe impl Send for Mmio {}
unsafe impl Sync for Mmio {}

impl Mmio {
    fn r(&self, reg: u32) -> u32 {
        debug_assert!(u64::from(reg) < BAR0_SIZE && reg & 3 == 0);
        // SAFETY: `reg` is a dword inside the mapping of BAR 0.
        unsafe { self.0.add(reg as usize).cast::<u32>().read_volatile() }
    }

    fn w(&self, reg: u32, v: u32) {
        debug_assert!(u64::from(reg) < BAR0_SIZE && reg & 3 == 0);
        // SAFETY: as above.
        unsafe { self.0.add(reg as usize).cast::<u32>().write_volatile(v) }
    }
}

fn init(_args: &str) -> bool {
    if rs2_ddk::kernel::cmdline_has("nvgputest") {
        made_up("AD104", 0x194a_1000, 12282);
        made_up("GB203", 0x1b3a_1000, 16303);
    }
    true
}

/// A card's registers in memory, with the values one has after its start-up.
fn made_up(name: &str, boot42: u32, mb: u32) {
    let mut bar = alloc::vec![0u32; BAR0_SIZE as usize / 4];
    let prom = nvhw::testrom::prom(3);
    for (i, b) in prom.chunks_exact(4).enumerate() {
        bar[vbios::PROM as usize / 4 + i] = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    for (reg, v) in [
        (chip::BOOT_42, boot42),
        (layout::GFW_BOOT_MASK, 1),
        (layout::GFW_BOOT, 0xff),
        (layout::FSP_BOOT, 0xff),
        (layout::USABLE_FB_MB, mb),
        // FWSEC's fuse: version 3, the second signature.
        (0x82_41e0, 7),
    ] {
        bar[reg as usize / 4] = v;
    }
    // The host bridge stands in for its configuration space.
    let d = pci::Device(rs2_ddk::PciDevice {
        bus: 0,
        dev: 0,
        func: 0,
        irq: 0,
        vendor: 0x10de,
        device: 0,
        class: 3,
        subclass: 0,
        progif: 0,
        _reserved: 0,
    });
    let io = Mmio(bar.as_mut_ptr().cast());
    let ok = look(&d, name, io);
    log!("nvgputest: {name} {}", if ok { "recognised" } else { "FAILED" });
    // Only as far as the first processor that does not run: all the files
    // are read and patched, and the way back is gone.
    if ok && rs2_ddk::kernel::cmdline_has("nvgsp") && boot42 >> 20 == 0x194 {
        core::mem::forget(bar);
        start(&d, name.into(), io);
    }
}

fn probe(d: &pci::Device) -> bool {
    if rs2_ddk::kernel::cmdline_has("nonvgpu") {
        return false;
    }
    let name = d.bdf();
    let bar = d.bar(0);
    if bar == 0 {
        log!("nvgpu {name}: {:04x} has no registers (BAR 0)", d.device);
        return false;
    }
    // The firmware leaves a card it does not use switched off.
    let command = d.read16(4);
    if command & MEMORY == 0 {
        d.write16(4, command | MEMORY);
    }
    let io = Mmio(rs2_ddk::mmio_map(bar, BAR0_SIZE));
    let known = !io.0.is_null() && look(d, &name, io);
    if !known && command & MEMORY == 0 {
        d.write16(4, command);
    }
    if known && rs2_ddk::kernel::cmdline_has("nvgsp") {
        start(d, name, io);
    } else if known && !rs2_ddk::kernel::cmdline_has("nvpower") {
        rest(d, &name);
    }
    known
}

/// The bus of a card whose power was asked to be cut, plus one.
static RESTING: AtomicU32 = AtomicU32::new(0);

/// Nothing uses the card: its power off where the firmware can do that (a
/// laptop), or it warms the machine and keeps the fans going. Not if the
/// screen is on it.
fn rest(d: &pci::Device, name: &str) {
    let Some(fb) = rs2_ddk::kernel::framebuffer() else { return };
    // BAR 1 is at most its video memory rounded up; BAR 3 comes behind it.
    let (from, to) = (d.bar(1), d.bar(1) + (64 << 30));
    let to = if d.bar(3) > from { d.bar(3) } else { to };
    if (from..to).contains(&fb.base) || (d.bar(3)..d.bar(3) + (64 << 20)).contains(&fb.base) {
        return log!("nvgpu {name}: the screen is on this card, which stays on");
    }
    // Its picture and its sound (which HDA leaves alone) do nothing; the
    // kernel refuses if anything else on the card still does, such as USB.
    for func in 0..8 {
        let f = pci::Device(rs2_ddk::PciDevice { func, ..d.0 });
        let class = f.read(8) >> 24;
        if f.read16(0) == 0x10de && (class == 3 || class == 4) {
            f.write16(4, f.read16(4) & !4);
        }
    }
    RESTING.store(d.bus as u32 + 1, Ordering::Release);
    rs2_ddk::acpi::card_power(d.bus, false);
}

/// GSP-RM's thread ends it when it is told to end itself. A card without
/// power gets it back: the next driver, or the firmware at a restart, looks
/// for it.
fn exit() {
    if let Some(bus) = RESTING.swap(0, Ordering::AcqRel).checked_sub(1) {
        if !rs2_ddk::acpi::card_power(bus as u8, true) {
            log!("nvgpu: the card on bus {bus} did not come back");
        }
    }
}

/// GSP-RM, on its own thread: the firmware files come later than this.
fn start(d: &pci::Device, name: String, io: Mmio) {
    let chip = chip::identify(io.r(chip::BOOT_42));
    let Some((chip, kind)) = chip.and_then(|c| Some((c, nvhw::rm::generation(c.family)?))) else {
        return log!("nvgpu {name}: nvgsp is for Ada and Blackwell only");
    };
    let family = chip.family;
    // The FSP starts GSP-RM without the VBIOS.
    let rom = if family.boot_path() == BootPath::Booter { flash(d, &name, io, family).unwrap_or_default() } else { Vec::new() };
    let d = pci::Device(d.0);
    let about = card::about(&d, chip.name, chip.id);
    let found = gsp::Found { family, kind, about, fb_mb: io.r(layout::USABLE_FB_MB), layout: regions(io, family).ok(), rom };
    if !rs2_ddk::thread::spawn("nvgsp", move || gsp::run(d, name, io, found)) {
        log!("nvgpu: no thread for GSP-RM");
    }
}

fn look(d: &pci::Device, name: &str, io: Mmio) -> bool {
    let (boot0, boot42) = (io.r(chip::BOOT_0), io.r(chip::BOOT_42));
    let Some(c) = chip::identify(boot42) else {
        log!("nvgpu {name}: {:04x} is not a chip this driver knows (boot {boot0:08x} {boot42:08x})", d.device);
        return false;
    };
    log!(
        "nvgpu {name}: {} ({}, {:04x} {:04x}:{:04x}) revision {:x}.{:x}",
        c.name,
        c.family.name(),
        d.device,
        d.read16(0x2c),
        d.read16(0x2e),
        c.major,
        c.minor
    );
    for n in [1, 3] {
        log!("nvgpu {name}: BAR {n} at {:#x}", d.bar(n));
    }

    // The card's own start-up.
    match c.family.boot_path() {
        BootPath::Booter => {
            let mask = io.r(layout::GFW_BOOT_MASK);
            let v = io.r(layout::GFW_BOOT);
            let done = !is_error(mask) && mask & 1 != 0 && !is_error(v) && v & 0xff == 0xff;
            log!("nvgpu {name}: start-up {} ({mask:08x} {v:08x})", if done { "finished" } else { "NOT finished" });
        }
        BootPath::Fsp => {
            let v = io.r(layout::FSP_BOOT);
            let done = !is_error(v) && v & 0xff == 0xff;
            log!("nvgpu {name}: security processor {} ({v:08x})", if done { "ready" } else { "NOT ready" });
        }
    }

    memory(name, io, c.family);

    match flash(d, name, io, c.family) {
        Ok(rom) => match Vbios::parse(&rom) {
            Ok(v) => bios(name, io, &v, c.family, rom.len()),
            Err(e) => log!("nvgpu {name}: VBIOS of {} bytes not understood: {e:?}", rom.len()),
        },
        Err(e) => log!(
            "nvgpu {name}: VBIOS not readable{}: {e:?} (first dwords {:08x} {:08x})",
            // The FSP starts GSP-RM without FWSEC.
            if c.family.boot_path() == BootPath::Fsp { ", and not needed to start this card" } else { "" },
            io.r(vbios::PROM),
            io.r(vbios::PROM + 4)
        ),
    }
    true
}

fn has_display(io: Mmio, family: Family) -> bool {
    let fuse = io.r(layout::FUSE_DISPLAY);
    family == Family::Turing || is_error(fuse) || fuse & 1 == 0
}

fn megabytes(io: Mmio, family: Family) -> u32 {
    if family == Family::Turing {
        let v = io.r(layout::LOCAL_MEMORY_RANGE);
        layout::local_memory_mb(v).unwrap_or(v)
    } else {
        io.r(layout::USABLE_FB_MB)
    }
}

/// The end of video memory.
fn regions(io: Mmio, family: Family) -> nvhw::Result<layout::Layout> {
    layout::layout(megabytes(io, family), has_display(io, family).then(|| io.r(layout::VGA_WORKSPACE)))
}

fn memory(name: &str, io: Mmio, family: Family) {
    let mb = megabytes(io, family);
    let (lo, hi) = (io.r(layout::WPR2_LO), io.r(layout::WPR2_HI));
    match layout::wpr2(lo, hi) {
        Some((a, b)) => log!("nvgpu {name}: WPR2 is already set, {a:#x} to {b:#x}: something started GSP-RM before"),
        None => log!("nvgpu {name}: WPR2 not set ({lo:08x} {hi:08x})"),
    }
    let (display, vga) = (has_display(io, family), io.r(layout::VGA_WORKSPACE));
    match regions(io, family) {
        Ok(l) => log!(
            "nvgpu {name}: {} MB of memory, VGA workspace {:#x} ({vga:08x}), FRTS {:#x}, display {}",
            l.fb >> 20,
            l.vga,
            l.frts,
            if display { "present" } else { "fused off" }
        ),
        Err(e) => log!("nvgpu {name}: memory not understood: {e:?} (size {mb:08x}, VGA workspace {vga:08x})"),
    }
}

/// The VBIOS. Where the flash is hidden behind its shadow, the shadow is
/// off while it is read, as Linux's nouveau does.
fn flash(d: &pci::Device, name: &str, io: Mmio, family: Family) -> nvhw::Result<Vec<u8>> {
    let read = || vbios::read(|at| io.r(vbios::PROM + at));
    let first = read();
    if first.is_ok() || family == Family::Blackwell {
        return first;
    }
    let shadow = d.read(ROM_SHADOW);
    if shadow & 1 == 0 {
        return first;
    }
    log!("nvgpu {name}: the VBIOS is behind its shadow ({shadow:08x}), off while it is read");
    d.write(ROM_SHADOW, shadow & !1);
    let r = read();
    d.write(ROM_SHADOW, shadow);
    r
}

fn bios(name: &str, io: Mmio, v: &Vbios, family: Family, len: usize) {
    match v.version() {
        Ok([a, b, c, d, e]) => {
            log!("nvgpu {name}: VBIOS {a:02x}.{b:02x}.{c:02x}.{d:02x}.{e:02x}, {len} bytes, {} images", v.images)
        }
        Err(e) => log!("nvgpu {name}: VBIOS of {len} bytes, {} images, no version: {e:?}", v.images),
    }
    // Blackwell's security processor has its own.
    if family.boot_path() != BootPath::Booter {
        return;
    }
    match v.fwsec(family.fwsec_version()) {
        Ok(f) => {
            log!(
                "nvgpu {name}: FWSEC at {:#x}: code {:#x}, data {:#x}, interface {:#x}, {} signatures for versions {:#x}",
                f.desc,
                f.imem,
                f.dmem,
                f.interface,
                f.signature_count,
                f.fuse_versions
            );
            if let Ok(reg) = f.fuse_register() {
                let fuse = io.r(reg);
                match f.signature_index(fuse) {
                    Ok(i) => log!("nvgpu {name}: signature {i} is for this card (fuse {reg:#x} is {fuse:#x})"),
                    Err(_) => log!("nvgpu {name}: no signature for this card (fuse {reg:#x} is {fuse:#x})"),
                }
            }
        }
        Err(e) => log!("nvgpu {name}: no FWSEC in the VBIOS: {e:?}"),
    }
}
