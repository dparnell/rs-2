//! Ensoniq AudioPCI: the ES1370 (QEMU's `ES1370`) and the ES1371 and
//! its successors, Creative's CT5880 and Ectiva's EV1938 (VMware's
//! "Sound Blaster" / `es1371` sound card).
//!
//! Output goes through DAC2 (the "voice" DAC; DAC1 is the synthesiser
//! channel). DAC2 plays a ring of [`RING_FRAMES`] 16-bit stereo frames
//! from memory page 0xc's frame registers and loops over it by itself;
//! its current count (in longwords, one frame each) is the position. The
//! serial interface's interrupts stay off: the mixer fills the ring from
//! the timer tick. The ADC records the same way into a ring of its own
//! (memory page 0xd), at DAC2's rate: from the AK4531's input mixer
//! (line in or the microphone) on the ES1370, from the AC'97 codec's
//! record select on the ES1371, whose converter runs the ADC at 48 kHz.
//! DAC2 and the ADC share the control and serial registers, which each
//! changes bit by bit.
//!
//! The ES1370 has an AK4531 mixer codec (write only) and makes DAC2's
//! rate by dividing 1411200 Hz: 44100 Hz exactly. The ES1371 has an
//! AC'97 codec behind its codec register and a sample rate converter,
//! programmed for 48000 Hz on DAC2.
//!
//! A loadable kernel module, `ES137X.KMD` (docs/MODULES.md): it was
//! `kernel/src/drivers/es137x.rs` until December 2026. The kernel's mixer
//! drives it through `rs2_ddk::audio` (the sound class of DDK 1.1).

#![no_std]

extern crate alloc;

use rs2_ddk::audio::{self, Input as _, RING_FRAMES, SOURCE_LINE, SOURCE_MIC};
use rs2_ddk::dma::Dma;
use rs2_ddk::port::{inl, outl, outw};
use rs2_ddk::{log, pci, time, PciMatch};

rs2_ddk::module! {
    name: "Ensoniq AudioPCI sound",
    // ES1370, ES1371, CT5880, and Ectiva's EV1938.
    pci: [
        PciMatch::id(0x1274, 0x5000),
        PciMatch::id(0x1274, 0x1371),
        PciMatch::id(0x1274, 0x5880),
        PciMatch::id(0x1102, 0x8938),
    ],
    probe: probe,
    exit: exit,
}

/// The chips this module runs (I/O base, control bits), for [`exit`].
static RUNNING: rs2_ddk::sync::SpinLock<alloc::vec::Vec<(u16, u32)>> = rs2_ddk::sync::SpinLock::new(alloc::vec::Vec::new());

/// Unloading: DACs, ADC and interrupts off (no more DMA into the rings,
/// which the kernel frees afterwards).
fn exit() {
    // (Taken first: in the `for` line the lock would be held throughout.)
    let all = core::mem::take(&mut *RUNNING.lock());
    for (io, ctrl) in all {
        quiet(io, ctrl);
        log!("es137x: I/O {io:#x} stopped");
    }
}

const RING_BYTES: usize = RING_FRAMES * 4;

// Registers (I/O BAR 0).
const CONTROL: u16 = 0x00;
const STATUS: u16 = 0x04;
const MEM_PAGE: u16 = 0x0c;
const CODEC_1370: u16 = 0x10;
const SRC_1371: u16 = 0x10;
const CODEC_1371: u16 = 0x14;
const LEGACY_1371: u16 = 0x18;
const SERIAL: u16 = 0x20;
const DAC2_COUNT: u16 = 0x28;
const ADC_COUNT: u16 = 0x2c;
// Memory page 0xc (DAC frames).
const PAGE_DAC: u32 = 0xc;
const DAC2_FRAME: u16 = 0x38;
const DAC2_SIZE: u16 = 0x3c;
// Memory page 0xd (ADC frames).
const PAGE_ADC: u32 = 0xd;
const ADC_FRAME: u16 = 0x30;
const ADC_SIZE: u16 = 0x34;

// CONTROL.
const DAC2_EN: u32 = 1 << 5;
const ADC_EN: u32 = 1 << 4;
const CDC_EN_1370: u32 = 1 << 1;
const SERR_DIS_1370: u32 = 1 << 0;
const fn pclkdiv_1370(rate: u32) -> u32 {
    (1_411_200 / rate - 2) << 16
}
/// ES1371: AC'97 warm reset (starts the bit clock).
const SYNC_RES_1371: u32 = 1 << 14;

// STATUS.
const CSTAT_1370: u32 = 1 << 10;
const AC97_RST_1371: u32 = 1 << 29;

// SERIAL: DAC2 16-bit stereo, end increment 2, looping, not paused.
const P2_MODE_16_STEREO: u32 = 3 << 2;
const P2_END_INC: u32 = 2 << 19;
const P2_PAUSE: u32 = 1 << 12;
/// SERIAL bits of the ADC (record channel 1): 16-bit stereo, interrupt,
/// loop select.
const R1_MODE_16_STEREO: u32 = 3 << 4;
const R1_BITS: u32 = 1 << 15 | 1 << 10 | 3 << 4;

// ES1371 sample rate converter.
const SRC_WE: u32 = 1 << 24;
const SRC_BUSY: u32 = 1 << 23;
const SRC_DISABLE: u32 = 1 << 22;
const SRC_DIS_P1: u32 = 1 << 21;
const SRC_DIS_P2: u32 = 1 << 20;
const SRC_DIS_R1: u32 = 1 << 19;
const SRC_KEEP: u32 = SRC_DISABLE | SRC_DIS_P1 | SRC_DIS_P2 | SRC_DIS_R1;
const SR_DAC1: u32 = 0x70;
const SR_DAC2: u32 = 0x74;
const SR_ADC: u32 = 0x78;
const SR_VOL_ADC: u32 = 0x6c;
const SR_VOL_DAC1: u32 = 0x7c;
const SR_VOL_DAC2: u32 = 0x7e;
const SR_TRUNC_N: u32 = 0;
const SR_INT_REGS: u32 = 1;
const SR_VFREQ_FRAC: u32 = 3;

// ES1371 AC'97 codec register.
const CODEC_RDY: u32 = 1 << 31;
const CODEC_WIP: u32 = 1 << 30;
const CODEC_PIRD: u32 = 1 << 23;
/// EV1938: set in every codec access.
const CODEC_EV1938: u32 = 1 << 26;

// AC'97 mixer registers.
const AC_RESET: u32 = 0x00;
const AC_MASTER: u32 = 0x02;
const AC_HEADPHONE: u32 = 0x04;
const AC_MIC: u32 = 0x0e;
const AC_LINE_IN: u32 = 0x10;
const AC_PCM_OUT: u32 = 0x18;
const AC_REC_SELECT: u32 = 0x1a;
const AC_REC_GAIN: u32 = 0x1c;
const AC_POWERDOWN: u32 = 0x26;
const AC_VENDOR1: u32 = 0x7c;
const AC_VENDOR2: u32 = 0x7e;

/// Polls of a busy bit before giving up (each an I/O read, about a
/// microsecond).
const SPINS: u32 = 0xa000;

#[derive(Clone, Copy, PartialEq)]
enum Chip {
    Es1370,
    Es1371,
}

/// DAC2: the ring the mixer fills.
pub struct Output {
    io: u16,
    ctrl: u32,
    ring: Dma,
    rate: u32,
    running: bool,
}

impl audio::Output for Output {
    fn ring(&mut self) -> &mut [i16] {
        unsafe { core::slice::from_raw_parts_mut(self.ring.ptr(0) as *mut i16, RING_FRAMES * 2) }
    }

    fn rate(&self) -> u32 {
        self.rate
    }

    /// The frame DAC2 plays next: its current count, in longwords.
    fn position(&self) -> usize {
        unsafe {
            outl(self.io + MEM_PAGE, PAGE_DAC);
            (inl(self.io + DAC2_SIZE) >> 16) as usize % RING_FRAMES
        }
    }

    fn running(&self) -> bool {
        self.running
    }

    /// Start playing the ring from frame 0 (the caller has filled it).
    fn start(&mut self) {
        let io = self.io;
        unsafe {
            outl(io + CONTROL, (inl(io + CONTROL) | self.ctrl) & !DAC2_EN);
            outl(io + MEM_PAGE, PAGE_DAC);
            outl(io + DAC2_FRAME, self.ring.base as u32);
            // Size in longwords, less one; the current count from 0.
            outl(io + DAC2_SIZE, RING_BYTES as u32 / 4 - 1);
            outl(io + SERIAL, inl(io + SERIAL) & R1_BITS | P2_MODE_16_STEREO | P2_END_INC);
            // Sample frames between (unused) interrupts, less one.
            outl(io + DAC2_COUNT, RING_FRAMES as u32 / 4 - 1);
            outl(io + CONTROL, inl(io + CONTROL) | DAC2_EN);
        }
        self.running = true;
    }

    fn stop(&mut self) {
        let io = self.io;
        unsafe {
            outl(io + SERIAL, inl(io + SERIAL) & R1_BITS | P2_PAUSE);
            outl(io + CONTROL, inl(io + CONTROL) & !DAC2_EN);
        }
        self.running = false;
    }

    fn diag(&self) -> alloc::string::String {
        let io = self.io;
        unsafe {
            outl(io + MEM_PAGE, PAGE_DAC);
            alloc::format!(
                "control {:#x}, status {:#x}, serial {:#x}, DAC2 frame {:#x} size {:#x} count {:#x}, src {:#x}",
                inl(io + CONTROL),
                inl(io + STATUS),
                inl(io + SERIAL),
                inl(io + DAC2_FRAME),
                inl(io + DAC2_SIZE),
                inl(io + DAC2_COUNT),
                inl(io + SRC_1371)
            )
        }
    }
}

/// The ADC: the ring it records into.
pub struct Input {
    io: u16,
    ctrl: u32,
    ring: Dma,
    rate: u32,
    running: bool,
    /// The ES1371's codec ([`CODEC_EV1938`] or 0); `None` on the ES1370.
    ac97: Option<u32>,
    source: u32,
}

impl audio::Input for Input {
    fn ring(&self) -> &[i16] {
        unsafe { core::slice::from_raw_parts(self.ring.ptr(0) as *const i16, RING_FRAMES * 2) }
    }

    fn rate(&self) -> u32 {
        self.rate
    }

    /// The frame the ADC records next: its current count, in longwords.
    fn position(&self) -> usize {
        unsafe {
            outl(self.io + MEM_PAGE, PAGE_ADC);
            (inl(self.io + ADC_SIZE) >> 16) as usize % RING_FRAMES
        }
    }

    fn running(&self) -> bool {
        self.running
    }

    fn start(&mut self) {
        let io = self.io;
        unsafe {
            core::ptr::write_bytes(self.ring.ptr(0), 0, RING_BYTES);
            outl(io + CONTROL, (inl(io + CONTROL) | self.ctrl) & !ADC_EN);
            outl(io + MEM_PAGE, PAGE_ADC);
            outl(io + ADC_FRAME, self.ring.base as u32);
            outl(io + ADC_SIZE, RING_BYTES as u32 / 4 - 1);
            outl(io + SERIAL, inl(io + SERIAL) & !R1_BITS | R1_MODE_16_STEREO);
            outl(io + ADC_COUNT, RING_FRAMES as u32 / 4 - 1);
            outl(io + CONTROL, inl(io + CONTROL) | ADC_EN);
        }
        self.running = true;
    }

    fn stop(&mut self) {
        unsafe { outl(self.io + CONTROL, inl(self.io + CONTROL) & !ADC_EN) };
        self.running = false;
    }

    fn sources(&self) -> u32 {
        SOURCE_LINE | SOURCE_MIC
    }

    fn set_source(&mut self, source: u32) -> u32 {
        let source = if source == 0 { self.source } else { source };
        let mic = source == SOURCE_MIC;
        match self.ac97 {
            Some(magic) => {
                let c = Es1371 { io: self.io, magic };
                c.codec_write(AC_REC_SELECT, if mic { 0x0000 } else { 0x0404 });
            }
            None => {
                // AK4531 input mixer switches: line left (bit 4) and right
                // (bit 3), or the microphone (bit 0) to both.
                let (l, r) = if mic { (0x01, 0x01) } else { (0x10, 0x08) };
                ak4531(self.io, 0x12, l);
                ak4531(self.io, 0x13, r);
            }
        }
        self.source = source;
        source
    }

    fn diag(&self) -> alloc::string::String {
        let io = self.io;
        unsafe {
            outl(io + MEM_PAGE, PAGE_ADC);
            alloc::format!(
                "control {:#x}, status {:#x}, serial {:#x}, ADC frame {:#x} size {:#x} count {:#x}",
                inl(io + CONTROL),
                inl(io + STATUS),
                inl(io + SERIAL),
                inl(io + ADC_FRAME),
                inl(io + ADC_SIZE),
                inl(io + ADC_COUNT)
            )
        }
    }
}

/// Write an AK4531 register (ES1370).
fn ak4531(io: u16, r: u16, v: u16) {
    spin(|| unsafe { inl(io + STATUS) } & CSTAT_1370 == 0);
    unsafe { outw(io + CODEC_1370, r << 8 | v) };
}

/// DACs, ADC and interrupts off.
fn quiet(io: u16, ctrl: u32) {
    unsafe {
        outl(io + SERIAL, 0);
        outl(io + CONTROL, ctrl & !(0x7 << 4));
    }
}

/// Wait up to `ms` milliseconds for `cond` (counted in waits of a
/// millisecond: a boot module probes with interrupts off).
fn poll(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..ms {
        if cond() {
            return true;
        }
        time::delay_ms(1);
    }
    cond()
}

fn spin(mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..SPINS {
        if cond() {
            return true;
        }
    }
    false
}

/// The ES1371's sample rate converter and AC'97 codec.
struct Es1371 {
    io: u16,
    /// [`CODEC_EV1938`] on the EV1938, else 0.
    magic: u32,
}

impl Es1371 {
    fn src_ready(&self) -> u32 {
        let io = self.io;
        let mut v = 0;
        spin(|| {
            v = unsafe { inl(io + SRC_1371) };
            v & SRC_BUSY == 0
        });
        v
    }

    fn src_write(&self, reg: u32, v: u32) {
        let r = self.src_ready() & SRC_KEEP;
        unsafe { outl(self.io + SRC_1371, r | (reg & 0x7f) << 25 | (v & 0xffff) | SRC_WE) };
    }

    /// Wait for the converter's state machine to be between accesses
    /// (state 1) so that a codec access does not collide with it; the
    /// returned value restores the converter afterwards.
    fn codec_window(&self) -> u32 {
        let io = self.io;
        let saved = self.src_ready();
        unsafe { outl(io + SRC_1371, (saved & SRC_KEEP) | 0x0001_0000) };
        spin(|| unsafe { inl(io + SRC_1371) } & 0x0087_0000 == 0);
        spin(|| unsafe { inl(io + SRC_1371) } & 0x0087_0000 == 0x0001_0000);
        saved
    }

    fn codec_write(&self, reg: u32, v: u32) {
        let io = self.io;
        spin(|| unsafe { inl(io + CODEC_1371) } & CODEC_WIP == 0);
        let saved = self.codec_window();
        unsafe { outl(io + CODEC_1371, (reg & 0x7f) << 16 | (v & 0xffff) | self.magic) };
        self.src_ready();
        unsafe { outl(io + SRC_1371, saved) };
    }

    fn codec_read(&self, reg: u32) -> Option<u16> {
        let io = self.io;
        for _ in 0..4 {
            spin(|| unsafe { inl(io + CODEC_1371) } & CODEC_WIP == 0);
            let saved = self.codec_window();
            unsafe { outl(io + CODEC_1371, (reg & 0x7f) << 16 | CODEC_PIRD | self.magic) };
            self.src_ready();
            unsafe { outl(io + SRC_1371, saved) };
            spin(|| unsafe { inl(io + CODEC_1371) } & CODEC_WIP == 0);
            let mut v = 0;
            if spin(|| {
                v = unsafe { inl(io + CODEC_1371) };
                v & CODEC_RDY != 0
            }) {
                if self.magic != 0 {
                    // The EV1938 shows the data a little after RDY.
                    for _ in 0..100 {
                        unsafe { inl(io + CONTROL) };
                    }
                    v = unsafe { inl(io + CODEC_1371) };
                }
                return Some(v as u16);
            }
        }
        None
    }

    /// Clear the converter's RAM and set unity volumes, then DAC2's rate.
    /// Every channel is set up for 48000 Hz (N = 16, integer step 16),
    /// the ADC too though it stays unused: the converter serves the
    /// channels in turn.
    fn src_init(&self, rate: u32) {
        let io = self.io;
        self.src_ready();
        unsafe { outl(io + SRC_1371, SRC_DISABLE) };
        for r in 0..0x80 {
            self.src_write(r, 0);
        }
        for base in [SR_DAC1, SR_DAC2, SR_ADC] {
            self.src_write(base + SR_TRUNC_N, 16 << 4);
            self.src_write(base + SR_INT_REGS, 16 << 10);
        }
        for v in [SR_VOL_ADC, SR_VOL_DAC1, SR_VOL_DAC2] {
            self.src_write(v, 1 << 12);
            self.src_write(v + 1, 1 << 12);
        }
        // DAC2: the rate in 1/32768ths of 3000 Hz, integer part in the
        // top six bits of INT_REGS, fraction in VFREQ_FRAC; the channel
        // held while it changes.
        let freq = ((rate << 15) + 1500) / 3000;
        let r = self.src_ready() & (SRC_DISABLE | SRC_DIS_P1 | SRC_DIS_R1);
        unsafe { outl(io + SRC_1371, r | SRC_DIS_P2) };
        self.src_write(SR_DAC2 + SR_INT_REGS, (freq >> 5) & 0xfc00);
        self.src_write(SR_DAC2 + SR_VFREQ_FRAC, freq & 0x7fff);
        self.src_ready();
        unsafe { outl(io + SRC_1371, 0) };
    }
}

/// The first sound device that comes up is used: decline when there is
/// one, else bring the chip up and hand it to the mixer.
fn probe(dev: &pci::Device) -> bool {
    if audio::present() {
        log!("es137x {}: another sound device is in use", dev.bdf());
        return false;
    }
    match bring_up(dev) {
        Some((out, inp)) => {
            let (io, ctrl) = (out.io, out.ctrl);
            if audio::register(out, inp) {
                RUNNING.lock().push((io, ctrl));
                true
            } else {
                quiet(io, ctrl);
                false
            }
        }
        None => false,
    }
}

/// Bring up an AudioPCI chip: DAC2 at its rate, the codec unmuted, and
/// the ADC.
fn bring_up(dev: &pci::Device) -> Option<(Output, Option<Input>)> {
    dev.enable();
    dev.set_intx_disabled(true);
    let chip = if (dev.vendor, dev.device) == (0x1274, 0x5000) { Chip::Es1370 } else { Chip::Es1371 };
    let rev = dev.read(0x08) & 0xff;
    let label = if chip == Chip::Es1370 { "ES1370" } else if dev.device == 0x5880 { "CT5880" } else { "ES1371" };
    let name = alloc::format!("es137x {}: {:04x}:{:04x} {label} rev {rev}", dev.bdf(), dev.vendor, dev.device);
    let b0 = dev.read(0x10);
    if b0 & 1 == 0 || b0 & !3 == 0 {
        log!("{name}: no I/O BAR");
        return None;
    }
    let io = (b0 & 0xffc0) as u16;
    let (ctrl, rate, codec) = match chip {
        Chip::Es1370 => {
            let rate = 44100;
            let ctrl = CDC_EN_1370 | SERR_DIS_1370 | pclkdiv_1370(rate);
            quiet(io, ctrl);
            let w = |r: u16, v: u16| ak4531(io, r, v);
            // AK4531: out of reset, clocks from the chip; master 0 dB,
            // voice (DAC2) 0 dB, both unmuted; voice and CD to the output
            // mixer. Line in and the microphone at 0 dB (0 dB microphone
            // amplifier) for the input mixer, which feeds the ADC.
            w(0x16, 0x03);
            w(0x17, 0x00);
            for (r, v) in [(0x00, 0x00), (0x01, 0x00), (0x02, 0x06), (0x03, 0x06), (0x08, 0x06), (0x09, 0x06), (0x0e, 0x06), (0x10, 0x06), (0x11, 0x0f), (0x14, 0x00), (0x15, 0x00), (0x18, 0x00), (0x19, 0x00)] {
                w(r, v);
            }
            (ctrl, rate, alloc::string::String::from("AK4531"))
        }
        Chip::Es1371 => {
            let ctrl = 0;
            quiet(io, ctrl);
            let c = Es1371 { io, magic: if dev.device == 0x8938 { CODEC_EV1938 } else { 0 } };
            unsafe {
                outl(io + LEGACY_1371, 0);
            }
            // Revisions whose codec needs the AC'97 reset line released:
            // CT5880 C, D and E, ES1371 rev 7 and 8 (CT5880 A).
            if matches!((dev.device, rev), (0x5880, 2..=4) | (0x1371, 7 | 8)) {
                unsafe { outl(io + STATUS, AC97_RST_1371) };
                time::delay_ms(20);
            }
            unsafe {
                outl(io + CONTROL, ctrl | SYNC_RES_1371);
                inl(io + CONTROL);
            }
            time::delay_ms(1);
            unsafe { outl(io + CONTROL, ctrl) };
            let rate = 48000;
            c.src_init(rate);
            c.codec_write(AC_RESET, 0);
            let ready = poll(600, || c.codec_read(AC_POWERDOWN).is_some_and(|v| v & 0xe == 0xe));
            let id = c.codec_read(AC_VENDOR1).zip(c.codec_read(AC_VENDOR2));
            let Some((v1, v2)) = id.filter(|&(a, b)| ready || (a, b) != (0xffff, 0xffff)) else {
                log!("{name}: no codec");
                quiet(io, ctrl);
                return None;
            };
            c.codec_write(AC_MASTER, 0x0000);
            c.codec_write(AC_HEADPHONE, 0x0000);
            c.codec_write(AC_PCM_OUT, 0x0808);
            // Recording: line in and the microphone off the analog
            // output, record gain 0 dB.
            c.codec_write(AC_MIC, 0x8008);
            c.codec_write(AC_LINE_IN, 0x8808);
            c.codec_write(AC_REC_GAIN, 0x0000);
            (ctrl, rate, alloc::format!("AC'97 codec {v1:04x}:{v2:04x}{}", if ready { "" } else { " (not ready)" }))
        }
    };
    // DMA memory below 4 GB (the frame address register is 32 bits).
    let Some(ring) = Dma::below(RING_BYTES, 1 << 32) else {
        quiet(io, ctrl);
        return None;
    };
    let inp = Dma::below(RING_BYTES, 1 << 32).map(|ring| {
        let ac97 = (chip == Chip::Es1371).then_some(if dev.device == 0x8938 { CODEC_EV1938 } else { 0 });
        let mut i = Input { io, ctrl, ring, rate, running: false, ac97, source: SOURCE_LINE };
        i.set_source(SOURCE_LINE);
        i
    });
    log!("{name}: {codec}, DAC2 {rate} Hz, 16-bit stereo{}", if inp.is_some() { ", ADC" } else { "" });
    Some((Output { io, ctrl, ring, rate, running: false }, inp))
}
