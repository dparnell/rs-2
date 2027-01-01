//! AC97.KMD: Intel ICH AC'97 audio controllers (82801AA and later, AMD and nVidia
//! chipsets with the same interface): QEMU's `AC97`, VirtualBox's
//! default sound card, Proxmox's `ac97`, older VMware.
//!
//! The native audio mixer registers (NAMBAR, I/O BAR 0) reach the
//! primary codec; the bus master registers (NABMBAR, I/O BAR 1) hold the
//! PCM out and PCM in DMA engines. The link is cold reset, the codec
//! waits for its DAC to be ready, master and PCM out volumes are set to
//! 0 dB unmuted and the front DAC runs at 48 kHz (set through variable
//! rate audio when the codec has it, else its fixed rate). PCM out plays
//! a ring of [`RING_FRAMES`] 16-bit stereo frames described by all 32
//! buffer descriptors; the last valid index is kept one behind the
//! current one, so the engine never runs dry. As with HD Audio, the
//! mixer fills the ring from the timer tick: no interrupts.
//!
//! PCM in records the codec's record select source (line in or the
//! microphone, at 0 dB record gain; their paths to the analog output
//! muted) at the output's rate into a ring of its own, described and
//! followed the same way.
//!
//! A loadable kernel module (docs/MODULES.md): it was the kernel's
//! `drivers/ac97.rs` and now reaches the kernel only through the DDK
//! (`crates/rs2-ddk`). The first sound device that comes up is the one
//! used, so it declines when another is in use. Unloading it stops both
//! engines.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::ptr::write_volatile;
use core::sync::atomic::{fence, Ordering};

use rs2_ddk::audio::{self, Input as _, RING_FRAMES, SOURCE_LINE, SOURCE_MIC};
use rs2_ddk::dma::Dma;
use rs2_ddk::port::{inb, inl, inw, outb, outl, outw};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{log, pci, time, PciMatch};

rs2_ddk::module! {
    name: "Intel AC'97 audio",
    pci: [
        // Intel 82801AA/AB (ICH, ICH0), ICH2, ICH3, ICH4, ICH5, ESB,
        // ICH6, ICH7, 440MX.
        PciMatch::id(0x8086, 0x2415), PciMatch::id(0x8086, 0x2425), PciMatch::id(0x8086, 0x2445),
        PciMatch::id(0x8086, 0x2485), PciMatch::id(0x8086, 0x24c5), PciMatch::id(0x8086, 0x24d5),
        PciMatch::id(0x8086, 0x25a6), PciMatch::id(0x8086, 0x266e), PciMatch::id(0x8086, 0x27de),
        PciMatch::id(0x8086, 0x7195),
        // AMD 768 and 8111.
        PciMatch::id(0x1022, 0x7445), PciMatch::id(0x1022, 0x746d),
        // nVidia nForce, nForce2, nForce3, CK8, CK8S, CK804, MCP04.
        PciMatch::id(0x10de, 0x01b1), PciMatch::id(0x10de, 0x006a), PciMatch::id(0x10de, 0x00da),
        PciMatch::id(0x10de, 0x008a), PciMatch::id(0x10de, 0x00ea), PciMatch::id(0x10de, 0x0059),
        PciMatch::id(0x10de, 0x003a),
    ],
    probe: probe,
    exit: exit,
}

/// The bus master register bases of the controllers this module runs,
/// for [`exit`].
static RUNNING: SpinLock<Vec<u16>> = SpinLock::new(Vec::new());

/// Unloading: every engine stopped (no more DMA into the rings, which
/// the kernel frees afterwards).
fn exit() {
    // (Taken first: in the `for` line the lock would be held throughout.)
    let all = core::mem::take(&mut *RUNNING.lock());
    for bm in all {
        quiet(bm);
        log!("ac97: controller at I/O {bm:#x} stopped");
    }
}

/// Wait up to `ms` milliseconds for `cond`: a short spin first, then in
/// waits of a millisecond (a boot module probes with interrupts off).
fn poll(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..1000 {
        if cond() {
            return true;
        }
        core::hint::spin_loop();
    }
    for _ in 0..ms {
        if cond() {
            return true;
        }
        time::delay_ms(1);
    }
    cond()
}

const RING_BYTES: usize = RING_FRAMES * 4;
/// Buffer descriptors (the hardware's fixed count).
const BDL_ENTRIES: usize = 32;
/// Frames per descriptor.
const ENTRY_FRAMES: usize = RING_FRAMES / BDL_ENTRIES;

// Mixer registers (NAMBAR).
const RESET: u16 = 0x00;
const MASTER: u16 = 0x02;
const HEADPHONE: u16 = 0x04;
const MIC: u16 = 0x0e;
const LINE_IN: u16 = 0x10;
const PCM_OUT: u16 = 0x18;
const REC_SELECT: u16 = 0x1a;
const REC_GAIN: u16 = 0x1c;
const POWERDOWN: u16 = 0x26;
const EXT_ID: u16 = 0x28;
const EXT_CTRL: u16 = 0x2a;
const FRONT_RATE: u16 = 0x2c;
const ADC_RATE: u16 = 0x32;
const VENDOR1: u16 = 0x7c;
const VENDOR2: u16 = 0x7e;

// Bus master registers (NABMBAR): the PCM in and PCM out boxes (each
// with the registers below at its offset) and global registers.
const PI: u16 = 0x00;
const PO: u16 = 0x10;
const BDBAR: u16 = 0x00;
const CIV: u16 = 0x04;
const LVI: u16 = 0x05;
const SR: u16 = 0x06;
const PICB: u16 = 0x08;
const CR: u16 = 0x0b;
const PO_CR: u16 = PO + CR;
const PI_CR: u16 = PI + CR;
const MC_CR: u16 = 0x2b;
const GLOB_CNT: u16 = 0x2c;
const GLOB_STA: u16 = 0x30;
const CAS: u16 = 0x34;

const CR_RPBM: u8 = 1;
const CR_RR: u8 = 2;
/// GLOB_CNT: AC'97 cold reset released (0 holds the link in reset).
const CNT_COLD: u32 = 2;
/// GLOB_STA: primary codec ready.
const STA_PCR: u32 = 1 << 8;

/// A DMA engine (PCM in or out) over a ring of [`RING_FRAMES`] frames
/// in [`BDL_ENTRIES`] descriptors.
struct Engine {
    /// The box's registers (NABMBAR plus [`PI`] or [`PO`]).
    reg: u16,
    bm: u16,
    /// The descriptor list, then the ring (a page on).
    mem: Dma,
    running: bool,
}

impl Engine {
    /// The frame the engine moves next: the current descriptor and the
    /// samples left in it. Also moves the last valid index along.
    fn position(&self) -> usize {
        let r = self.reg;
        let (civ, picb) = loop {
            let civ = unsafe { inb(r + CIV) } as usize & 31;
            let picb = unsafe { inw(r + PICB) } as usize;
            if unsafe { inb(r + CIV) } as usize & 31 == civ {
                break (civ, picb);
            }
        };
        if self.running {
            unsafe { outb(r + LVI, ((civ + BDL_ENTRIES - 1) % BDL_ENTRIES) as u8) };
        }
        let left = (picb / 2).min(ENTRY_FRAMES);
        (civ * ENTRY_FRAMES + ENTRY_FRAMES - left) % RING_FRAMES
    }

    fn reset(&self) {
        let r = self.reg;
        unsafe {
            outb(r + CR, 0);
            outb(r + CR, CR_RR);
        }
        poll(10, || unsafe { inb(r + CR) } & CR_RR == 0);
        unsafe { outw(r + SR, 0x1c) };
    }

    fn start(&mut self) {
        self.reset();
        let r = self.reg;
        unsafe {
            outl(r + BDBAR, self.mem.base as u32);
            outb(r + LVI, BDL_ENTRIES as u8 - 1);
            fence(Ordering::SeqCst);
            // No interrupts (IOCE, FEIE, LVBIE clear).
            outb(r + CR, CR_RPBM);
        }
        self.running = true;
    }

    fn stop(&mut self) {
        unsafe { outb(self.reg + CR, 0) };
        self.running = false;
    }

    fn diag(&self, what: &str) -> alloc::string::String {
        let (r, bm) = (self.reg, self.bm);
        unsafe {
            alloc::format!(
                "{what} civ {} lvi {} sr {:#x} picb {} cr {:#x}, glob_cnt {:#x} glob_sta {:#x}",
                inb(r + CIV),
                inb(r + LVI),
                inw(r + SR),
                inw(r + PICB),
                inb(r + CR),
                inl(bm + GLOB_CNT),
                inl(bm + GLOB_STA)
            )
        }
    }
}

/// The PCM out engine: the ring the mixer fills.
pub struct Output {
    e: Engine,
    rate: u32,
}

impl audio::Output for Output {
    fn ring(&mut self) -> &mut [i16] {
        unsafe { core::slice::from_raw_parts_mut(self.e.mem.ptr(4096) as *mut i16, RING_FRAMES * 2) }
    }

    fn rate(&self) -> u32 {
        self.rate
    }

    /// The frame the hardware plays next.
    fn position(&self) -> usize {
        self.e.position()
    }

    fn running(&self) -> bool {
        self.e.running
    }

    /// Start playing the ring from frame 0 (the caller has filled it).
    fn start(&mut self) {
        self.e.start();
    }

    fn stop(&mut self) {
        self.e.stop();
    }

    fn diag(&self) -> alloc::string::String {
        self.e.diag("PCM out")
    }
}

/// The PCM in engine: the ring the codec's ADC records into.
pub struct Input {
    e: Engine,
    mix: u16,
    rate: u32,
    source: u32,
}

impl audio::Input for Input {
    fn ring(&self) -> &[i16] {
        unsafe { core::slice::from_raw_parts(self.e.mem.ptr(4096) as *const i16, RING_FRAMES * 2) }
    }

    fn rate(&self) -> u32 {
        self.rate
    }

    /// The frame the ADC records next.
    fn position(&self) -> usize {
        self.e.position()
    }

    fn running(&self) -> bool {
        self.e.running
    }

    fn start(&mut self) {
        unsafe { core::ptr::write_bytes(self.e.mem.ptr(4096), 0, RING_BYTES) };
        self.e.start();
    }

    fn stop(&mut self) {
        self.e.stop();
    }

    fn sources(&self) -> u32 {
        SOURCE_LINE | SOURCE_MIC
    }

    /// The record select register: both channels from line in or the
    /// microphone.
    fn set_source(&mut self, source: u32) -> u32 {
        let source = if source == 0 { self.source } else { source };
        let c = Codec { mix: self.mix, bm: self.e.bm };
        c.write(REC_SELECT, if source == SOURCE_MIC { 0x0000 } else { 0x0404 });
        self.source = source;
        source
    }

    fn diag(&self) -> alloc::string::String {
        self.e.diag("PCM in")
    }
}

/// Quiet the controller: every DMA engine stopped and reset, interrupts
/// off.
fn quiet(bm: u16) {
    for cr in [PI_CR, PO_CR, MC_CR] {
        unsafe {
            outb(bm + cr, 0);
            outb(bm + cr, CR_RR);
        }
    }
    let cnt = unsafe { inl(bm + GLOB_CNT) };
    unsafe { outl(bm + GLOB_CNT, cnt & !1) };
}

struct Codec {
    mix: u16,
    bm: u16,
}

impl Codec {
    /// Wait for the codec access semaphore (reads 0 when it is ours).
    fn claim(&self) {
        let bm = self.bm;
        poll(5, || unsafe { inb(bm + CAS) } & 1 == 0);
    }

    fn read(&self, r: u16) -> u16 {
        self.claim();
        unsafe { inw(self.mix + r) }
    }

    fn write(&self, r: u16, v: u16) {
        self.claim();
        unsafe { outw(self.mix + r, v) };
    }
}

/// The first sound device that comes up is used: decline when there is
/// one, else bring the controller up and hand it to the mixer.
fn probe(dev: &pci::Device) -> bool {
    if audio::present() {
        log!("ac97 {}: another sound device is in use", dev.bdf());
        return false;
    }
    match bring_up(dev) {
        Some((out, inp)) => {
            let bm = out.e.bm;
            if audio::register(out, inp) {
                RUNNING.lock().push(bm);
                true
            } else {
                quiet(bm);
                false
            }
        }
        None => false,
    }
}

/// Bring up an AC'97 controller and its primary codec: PCM out, and PCM
/// in at the same rate if the codec takes it.
fn bring_up(dev: &pci::Device) -> Option<(Output, Option<Input>)> {
    dev.enable();
    dev.set_intx_disabled(true);
    let (b0, b1) = (dev.read(0x10), dev.read(0x14));
    let name = alloc::format!("ac97 {}: {:04x}:{:04x}", dev.bdf(), dev.0.vendor, dev.0.device);
    if b0 & 1 == 0 || b1 & 1 == 0 || b0 & !3 == 0 || b1 & !3 == 0 {
        log!("{name}: no I/O BARs");
        return None;
    }
    // ICH4 and later: the I/O BARs answer only with IOSE set.
    if dev.0.vendor == 0x8086 && matches!(dev.0.device, 0x24c5 | 0x24d5 | 0x25a6 | 0x266e | 0x27de) {
        let v = dev.read(0x40);
        dev.write(0x40, v | 1 << 8);
    }
    let (mix, bm) = ((b0 & 0xfffc) as u16, (b1 & 0xffc0) as u16);
    quiet(bm);
    // Cold reset: hold the link in reset, then release it and wait for
    // the primary codec.
    unsafe { outl(bm + GLOB_CNT, 0) };
    time::delay_ms(1);
    unsafe { outl(bm + GLOB_CNT, CNT_COLD) };
    if !poll(600, || unsafe { inl(bm + GLOB_STA) } & STA_PCR != 0) {
        log!("{name}: no codec");
        quiet(bm);
        return None;
    }
    let c = Codec { mix, bm };
    c.write(RESET, 0);
    // DAC, analog mixer and reference ready.
    if !poll(600, || c.read(POWERDOWN) & 0xe == 0xe) {
        log!("{name}: codec not ready ({:#06x})", c.read(POWERDOWN));
    }
    let id = (c.read(VENDOR1) as u32) << 16 | c.read(VENDOR2) as u32;
    // 0 dB, unmuted.
    c.write(MASTER, 0x0000);
    c.write(HEADPHONE, 0x0000);
    c.write(PCM_OUT, 0x0808);
    let ext = c.read(EXT_ID);
    let mut rate = 48000;
    let vra = ext != 0xffff && ext & 1 != 0;
    if vra {
        c.write(EXT_CTRL, c.read(EXT_CTRL) | 1);
        c.write(FRONT_RATE, 48000);
        let r = c.read(FRONT_RATE) as u32;
        if (8000..=48000).contains(&r) {
            rate = r;
        }
    }
    // Recording: line in and the microphone off the analog output, the
    // record gain at 0 dB; the ADC at the DAC's rate.
    c.write(MIC, 0x8008);
    c.write(LINE_IN, 0x8808);
    c.write(REC_GAIN, 0x0000);
    let mut in_ok = true;
    if vra {
        c.write(ADC_RATE, rate as u16);
        in_ok = c.read(ADC_RATE) as u32 == rate;
    } else if rate != 48000 {
        in_ok = false;
    }
    // 16-bit stereo PCM: the channel and sample size fields of GLOB_CNT
    // left at 0.
    let cnt = unsafe { inl(bm + GLOB_CNT) } & !(3 << 20 | 3 << 22);
    unsafe { outl(bm + GLOB_CNT, cnt | CNT_COLD) };
    // DMA memory below 4 GB: the descriptor list, then the ring.
    let Some(mem) = Dma::below(4096 + RING_BYTES, 1 << 32) else {
        quiet(bm);
        return None;
    };
    fill_bdl(&mem);
    let inp = in_ok
        .then(|| Dma::below(4096 + RING_BYTES, 1 << 32))
        .flatten()
        .map(|mem| {
            fill_bdl(&mem);
            let e = Engine { reg: bm + PI, bm, mem, running: false };
            e.reset();
            let mut i = Input { e, mix, rate, source: SOURCE_LINE };
            i.set_source(SOURCE_LINE);
            i
        });
    log!(
        "{name}: codec {:04x}:{:04x}{}, {} Hz, 16-bit stereo{}",
        id >> 16,
        id & 0xffff,
        if vra { ", variable rate" } else { "" },
        rate,
        if inp.is_some() { ", PCM in" } else { "" }
    );
    let e = Engine { reg: bm + PO, bm, mem, running: false };
    e.reset();
    Some((Output { e, rate }, inp))
}

/// A ring's descriptors (at the start of `mem`, the ring a page on):
/// [`ENTRY_FRAMES`] frames each.
fn fill_bdl(mem: &Dma) {
    let b = mem.ptr(0) as *mut u32;
    let ring = mem.addr(4096);
    for i in 0..BDL_ENTRIES {
        let a = ring + (i * ENTRY_FRAMES * 4) as u64;
        unsafe {
            write_volatile(b.add(i * 2), a as u32);
            // Samples (16-bit) in the buffer; no interrupt on completion.
            write_volatile(b.add(i * 2 + 1), (ENTRY_FRAMES * 2) as u32);
        }
    }
}
