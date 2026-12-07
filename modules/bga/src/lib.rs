//! The Bochs graphics adapter (QEMU's standard VGA, `-vga std`, PCI
//! 1234:1111) as a display driver module, `BGA.KMD`: the proof of the
//! DDK's display class (docs/MODULES.md, "Display and input").
//!
//! The firmware's GOP leaves the adapter in a linear-framebuffer mode;
//! this driver adds mode changes (`VIDEO=`, the display settings). The
//! "DISPI" registers are reached through the index/data ports 0x1ce and
//! 0x1cf; the framebuffer is BAR 0, shown by the adapter as it is (no
//! `update`). No hardware cursor.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

use rs2_ddk::display::{Display, Framebuffer, FB_BGRX};
use rs2_ddk::port::{inw, outw};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{log, pci, PciMatch};

rs2_ddk::module! {
    name: "Bochs/QEMU standard VGA",
    pci: [PciMatch::id(0x1234, 0x1111)],
    probe: probe,
    exit: exit,
}

const INDEX: u16 = 0x1ce;
const DATA: u16 = 0x1cf;

const REG_ID: u16 = 0;
const REG_XRES: u16 = 1;
const REG_YRES: u16 = 2;
const REG_BPP: u16 = 3;
const REG_ENABLE: u16 = 4;
const REG_VIRT_WIDTH: u16 = 6;
const REG_VIRT_HEIGHT: u16 = 7;
const REG_X_OFFSET: u16 = 8;
const REG_Y_OFFSET: u16 = 9;
/// Video memory in 64 KB units (ID 0xb0c5 on).
const REG_VIDEO_MEMORY_64K: u16 = 10;

const ENABLED: u16 = 0x01;
/// XRES, YRES and BPP read as the maxima.
const GETCAPS: u16 = 0x02;
const LFB_ENABLED: u16 = 0x40;

/// The modes offered, as far as the video memory and the adapter allow.
const MODES: &[(u32, u32)] = &[
    (640, 480),
    (800, 600),
    (1024, 768),
    (1152, 864),
    (1280, 720),
    (1280, 800),
    (1280, 960),
    (1280, 1024),
    (1440, 900),
    (1600, 900),
    (1600, 1200),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (2560, 1600),
    (3840, 2160),
];

/// The largest area PM maps (what a 3840x2160 screen takes).
const PM_AREA_MAX: u64 = 3840 * 2160 * 4;

/// The registers: one access at a time (index, then data).
static REGS: SpinLock<()> = SpinLock::new(());

fn read(reg: u16) -> u16 {
    let _g = REGS.lock();
    unsafe {
        outw(INDEX, reg);
        inw(DATA)
    }
}

fn write(reg: u16, v: u16) {
    let _g = REGS.lock();
    unsafe {
        outw(INDEX, reg);
        outw(DATA, v);
    }
}

struct Bga {
    /// The framebuffer (BAR 0).
    lfb: u64,
    vram: u64,
    max: (u32, u32),
}

impl Display for Bga {
    fn modes(&self) -> Vec<(u32, u32)> {
        MODES.iter().copied().filter(|&(w, h)| w <= self.max.0 && h <= self.max.1 && w as u64 * h as u64 * 4 <= self.vram).collect()
    }

    fn set_mode(&self, w: u32, h: u32) -> Option<Framebuffer> {
        if w > self.max.0 || h > self.max.1 || w as u64 * h as u64 * 4 > self.vram || w % 8 != 0 {
            return None;
        }
        write(REG_ENABLE, 0);
        write(REG_XRES, w as u16);
        write(REG_YRES, h as u16);
        write(REG_BPP, 32);
        write(REG_VIRT_WIDTH, w as u16);
        write(REG_VIRT_HEIGHT, h as u16);
        write(REG_X_OFFSET, 0);
        write(REG_Y_OFFSET, 0);
        write(REG_ENABLE, ENABLED | LFB_ENABLED);
        if (read(REG_XRES) as u32, read(REG_YRES) as u32, read(REG_BPP)) != (w, h, 32) {
            log!("bga: the adapter refused {w}x{h}");
            return None;
        }
        Some(Framebuffer { base: self.lfb, size: self.vram, width: w, height: h, stride: w, format: FB_BGRX })
    }

    fn pm_area(&self) -> Option<(u64, u64)> {
        Some((self.lfb, self.vram.min(PM_AREA_MAX)))
    }
}

fn probe(d: &pci::Device) -> bool {
    let id = read(REG_ID);
    if !(0xb0c0..=0xb0cf).contains(&id) {
        log!("bga {}: no DISPI registers (ID {id:#x})", d.bdf());
        return false;
    }
    let lfb = d.bar(0);
    if lfb == 0 || d.read(0x10) & 1 != 0 {
        log!("bga {}: BAR 0 is not memory", d.bdf());
        return false;
    }
    let vram = match id >= 0xb0c5 {
        true => read(REG_VIDEO_MEMORY_64K) as u64 * 65536,
        false => 0,
    };
    let vram = if vram == 0 { 8 << 20 } else { vram };
    // The maxima: with GETCAPS set beside what ENABLE holds (clearing
    // ENABLED would switch the display off).
    let en = read(REG_ENABLE);
    write(REG_ENABLE, en | GETCAPS);
    let max = (read(REG_XRES) as u32, read(REG_YRES) as u32);
    write(REG_ENABLE, en & !GETCAPS);
    d.enable();
    let cur = (read(REG_XRES), read(REG_YRES), read(REG_BPP));
    log!(
        "bga {}: ID {id:#x}, {} MB at {lfb:#x}, at most {}x{}, now {}x{}x{}{}",
        d.bdf(),
        vram >> 20,
        max.0,
        max.1,
        cur.0,
        cur.1,
        cur.2,
        if en & ENABLED != 0 { "" } else { " (VGA)" }
    );
    rs2_ddk::display::register(Bga { lfb, vram, max })
}

/// Unloading: the adapter stays in its mode (the screen keeps drawing
/// into it).
fn exit() {}
