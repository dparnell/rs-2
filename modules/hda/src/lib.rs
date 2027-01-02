//! HDA.KMD: Intel High Definition Audio controllers (PCI class 04.03): ICH6 and
//! later chipsets, QEMU's `intel-hda`/`ich9-intel-hda`, VMware's "HD
//! Audio" and Proxmox's ich9-intel-hda.
//!
//! The controller is reset, codec verbs go through the CORB and RIRB
//! rings (or the immediate command registers when the rings do not
//! answer), and each codec's audio function group is walked for an output
//! pin (line out, speaker, headphone) and the path from it back to a DAC
//! through mixers and selectors. Every such pin is enabled, the
//! amplifiers on its path are unmuted at 0 dB and the DACs are bound to
//! one output stream: 48 kHz, 16-bit stereo, played from a ring of
//! [`RING_FRAMES`] frames described by a buffer descriptor list of four
//! entries. The kernel's software mixer fills the ring ahead of
//! the hardware's link position (LPIB) from the timer tick, so the stream
//! raises no interrupts.
//!
//! Input: the first codec with an ADC that reaches an input pin (line
//! in, microphone, aux) through selectors and mixers records into the
//! first input stream, 48 kHz 16-bit stereo, a ring like the output's.
//! The path of the selected source is set up when it is chosen: the pin
//! enabled for input (with an 80 % microphone bias voltage where the pin
//! offers it), the connections selected and the amplifiers on the way at
//! 0 dB.
//!
//! Headphones: where a codec has both a headphone jack that can tell and
//! speakers, a thread asks twice a second whether something is plugged in and
//! turns the speakers off while it is.
//!
//! A loadable kernel module (docs/MODULES.md): it was the kernel's
//! `drivers/hda.rs` and now reaches the kernel only through the DDK
//! (`crates/rs2-ddk`). The kernel offers it every PCI function of class
//! 04.03, and of 04.01 for Intel's chipsets with an audio DSP (most laptops'
//! from 2018 on), which say that they are that; the DSP is not used. In all, the first sound device that comes up is the one used, so it
//! declines when another is in use, and a graphics card's sound for HDMI. Unloading it stops the streams and
//! puts the controller in reset.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, AtomicU32, Ordering};

use rs2_ddk::audio::{self, Input as _, RING_FRAMES, SOURCE_LINE, SOURCE_MIC};
use rs2_ddk::dma::Dma;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{log, pci, thread, time, PciMatch};

rs2_ddk::module! {
    name: "Intel High Definition Audio",
    init: init,
    pci: [PciMatch::class(4, 3), PciMatch::class(4, 1)],
    probe: probe,
    exit: exit,
}

/// `STEPS=n`: bring a controller up as far as step `n` of [`step`] and leave
/// it, each step logged before it is taken: to find out which one a machine
/// stops at (loaded as a process, `KMOD LOAD /P`, a loop ends only that).
static STEPS: AtomicU32 = AtomicU32::new(u32::MAX);

/// Whether to take step `n`, `what`.
fn step(n: u32, what: &str) -> bool {
    let last = STEPS.load(Ordering::Relaxed);
    if last == u32::MAX {
        return true;
    }
    if n > last {
        log!("hda: stopped before step {n}: {what}");
        return false;
    }
    log!("hda: step {n}: {what}");
    // (For the line to get out.)
    time::sleep_ms(300);
    true
}

/// `COEF=index:clear:set` (hexadecimal, several): change a Realtek codec's
/// coefficients after its own setup, to try what a machine's speakers need.
static TRY_COEFS: SpinLock<Vec<(u32, u16, u16)>> = SpinLock::new(Vec::new());

/// `VERB=node:verb` (hexadecimal, several; the verb as its 20 bits): sent
/// when headphones are found plugged in, and the answers logged, to find out
/// why a machine's stay silent. `F0700` reads a pin's control, `BA000` and
/// `B8000` its output amplifier, left and right.
static TRY_VERBS: SpinLock<Vec<(u32, u32)>> = SpinLock::new(Vec::new());

/// Clear and set bits of coefficient `index`; what it was.
fn coef(l: &mut Link, cad: u32, index: u32, clear: u16, set: u16) -> Option<u16> {
    coef_of(l, cad, COEFS, index, clear, set)
}

/// The same of the coefficients behind node `nid`.
fn coef_of(l: &mut Link, cad: u32, nid: u32, index: u32, clear: u16, set: u16) -> Option<u16> {
    l.cmd(cad, nid, SET_COEF_INDEX << 16 | index)?;
    let was = l.cmd(cad, nid, GET_COEF << 16)? as u16;
    let new = was & !clear | set;
    if new != was {
        l.cmd(cad, nid, SET_COEF_INDEX << 16 | index)?;
        l.cmd(cad, nid, SET_COEF << 16 | new as u32)?;
    }
    log!("hda: codec {cad}: coefficient {nid:#x}:{index:#x} {was:#06x} -> {new:#06x}");
    Some(was)
}

/// Wait, letting others run where that is allowed.
fn pause(ms: u64) {
    if thread::may_sleep() { time::sleep_ms(ms) } else { time::delay_ms(ms) }
}

/// The ALC294's headphone amplifier starts once after power-on: its
/// procedure against the pop, with the pin off and mute. Without it the
/// headphones may stay silent.
fn start_headphones(l: &mut Link, cad: u32) {
    const PIN: u32 = 0x21;
    const AMP: u32 = 0x58;
    l.cmd(cad, PIN, SET_AMP << 16 | 0xb080);
    pause(100);
    l.cmd(cad, PIN, SET_PIN_CTL << 8);
    // By hand, start, until it is done, by itself again.
    coef(l, cad, 0x6f, 0xf, 0);
    coef_of(l, cad, AMP, 0, 0x8000, 0x8000);
    let mut n = 0;
    while n < 20 {
        l.cmd(cad, AMP, SET_COEF_INDEX << 16 | 1);
        if l.cmd(cad, AMP, GET_COEF << 16).is_none_or(|v| v & 0x80 == 0) {
            break;
        }
        pause(50);
        n += 1;
    }
    log!("hda: codec {cad}: headphone amplifier started after {} ms", n * 50);
    coef(l, cad, 0x6f, 0xf, 0xb);
    pause(50);
}

/// What a codec needs that its widgets do not tell. `id` its vendor and
/// device, `machine` its subsystem ID.
fn quirks(l: &mut Link, cad: u32, id: u32, machine: u32) {
    if id >> 16 != 0x10ec {
        return;
    }
    if id == 0x10ec_0294 {
        // The external amplifier's line follows the EAPD verbs.
        coef(l, cad, 0x10, 1 << 15, 0);
        if machine >> 16 == 0x1043 {
            // ASUS: Windows leaves these so that, after a warm restart, the
            // speakers are mute (66h) or distorted (1Bh).
            coef(l, cad, 0x66, 1 << 4, 0);
            coef(l, cad, 0x1b, 0, 1 << 10);
        }
        start_headphones(l, cad);
    }
    let tries = TRY_COEFS.lock().clone();
    for (index, clear, set) in tries {
        coef(l, cad, index, clear, set);
    }
}

fn init(args: &str) -> bool {
    let hex = |v: &str| u16::from_str_radix(v, 16).ok();
    for a in args.split_whitespace() {
        if let Some((n, v)) = a.to_ascii_uppercase().strip_prefix("VERB=").and_then(|v| v.split_once(':'))
            && let (Ok(n), Ok(v)) = (u32::from_str_radix(n, 16), u32::from_str_radix(v, 16))
        {
            TRY_VERBS.lock().push((n, v));
        }
        let mut v = a.to_ascii_uppercase().strip_prefix("COEF=").map(|v| v.split(':').map(hex).collect::<Vec<_>>()).unwrap_or_default().into_iter().flatten();
        if let (Some(index), Some(clear), Some(set)) = (v.next(), v.next(), v.next()) {
            TRY_COEFS.lock().push((index as u32, clear, set));
        }
    }
    let steps = args.split_whitespace().find_map(|a| a.to_ascii_uppercase().strip_prefix("STEPS=").and_then(|n| n.parse().ok()));
    STEPS.store(steps.unwrap_or(u32::MAX), Ordering::Relaxed);
    true
}

/// The register windows of the controllers this module runs, for
/// [`exit`].
static RUNNING: SpinLock<Vec<usize>> = SpinLock::new(Vec::new());

/// Unloading: every stream stopped, the command rings off and the
/// controller in reset (no more DMA into the memory the kernel frees
/// afterwards).
fn exit() {
    // (Taken first: in the `for` line the lock would be held throughout.)
    let all = core::mem::take(&mut *RUNNING.lock());
    for regs in all {
        quiet(regs as *mut u8);
        log!("hda: controller at {regs:#x} stopped");
    }
}

/// Stop every stream and the command rings, and put the controller in
/// reset.
fn quiet(regs: *mut u8) {
    let gcap = rd16(regs, GCAP);
    let streams = (gcap >> 8 & 0xf) as usize + (gcap >> 12 & 0xf) as usize + (gcap >> 3 & 0x1f) as usize;
    for i in 0..streams {
        sd_stop(regs, SD_BASE + i * 0x20);
    }
    wr32(regs, INTCTL, 0);
    wr8(regs, CORBCTL, 0);
    wr8(regs, RIRBCTL, 0);
    wr32(regs, GCTL, rd32(regs, GCTL) & !1);
}

const PAGE: usize = 4096;

const RING_BYTES: usize = RING_FRAMES * 4;
/// Buffer descriptor list entries the ring is split into.
const BDL_ENTRIES: usize = 4;
/// Stream tag of the output stream (1-15).
const TAG: u32 = 1;
/// Stream tag of the input stream.
const TAG_IN: u32 = 2;
/// 48 kHz, 16 bits, 2 channels (stream format and converter format).
const FORMAT: u16 = 0x0011;

// Global registers.
const GCAP: usize = 0x00;
const VMIN: usize = 0x02;
const VMAJ: usize = 0x03;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0e;
const INTCTL: usize = 0x20;
const CORBLBASE: usize = 0x40;
const CORBUBASE: usize = 0x44;
const CORBWP: usize = 0x48;
const CORBRP: usize = 0x4a;
const CORBCTL: usize = 0x4c;
const CORBSIZE: usize = 0x4e;
const RIRBLBASE: usize = 0x50;
const RIRBUBASE: usize = 0x54;
const RIRBWP: usize = 0x58;
const RINTCNT: usize = 0x5a;
const RIRBCTL: usize = 0x5c;
const RIRBSTS: usize = 0x5d;
const RIRBSIZE: usize = 0x5e;
const ICOI: usize = 0x60;
const ICII: usize = 0x64;
const ICIS: usize = 0x68;
/// First stream descriptor; input streams come first, then output.
const SD_BASE: usize = 0x80;

// Stream descriptor registers (relative).
const SD_CTL: usize = 0x00;
const SD_STS: usize = 0x03;
const SD_LPIB: usize = 0x04;
const SD_CBL: usize = 0x08;
const SD_LVI: usize = 0x0c;
const SD_FMT: usize = 0x12;
const SD_BDPL: usize = 0x18;
const SD_BDPU: usize = 0x1c;

const SD_CTL_SRST: u32 = 1;
const SD_CTL_RUN: u32 = 2;

// Verbs (12-bit verb, 8-bit payload).
const GET_PARAM: u32 = 0xf00;
const GET_CONN_LIST: u32 = 0xf02;
const SET_CONN_SELECT: u32 = 0x701;
const SET_POWER: u32 = 0x705;
const SET_STREAM: u32 = 0x706;
const SET_PIN_CTL: u32 = 0x707;
const SET_EAPD: u32 = 0x70c;
const GET_PIN_SENSE: u32 = 0xf09;
const MEASURE_PIN_SENSE: u32 = 0x709;
const GET_CONFIG_DEFAULT: u32 = 0xf1c;
const GET_SUBSYSTEM: u32 = 0xf20;
// Verbs with a 16-bit payload (4-bit verb).
const SET_FORMAT: u32 = 0x2;
/// Realtek's processing coefficients: index, then value, at node 20h.
const SET_COEF_INDEX: u32 = 0x5;
const SET_COEF: u32 = 0x4;
const GET_COEF: u32 = 0xc;
const COEFS: u32 = 0x20;
const SET_AMP: u32 = 0x3;

// Parameters.
const P_VENDOR: u32 = 0x00;
const P_NODES: u32 = 0x04;
const P_FG_TYPE: u32 = 0x05;
const P_WIDGET_CAPS: u32 = 0x09;
const P_PIN_CAPS: u32 = 0x0c;
const P_IN_AMP: u32 = 0x0d;
const P_CONN_LEN: u32 = 0x0e;
const P_OUT_AMP: u32 = 0x12;

// Widget types (capabilities bits 23:20).
const W_OUTPUT: u32 = 0;
const W_INPUT: u32 = 1;
const W_MIXER: u32 = 2;
const W_SELECTOR: u32 = 3;
const W_PIN: u32 = 4;

const CMD_TIMEOUT_MS: u64 = 50;

fn rd8(r: *mut u8, o: usize) -> u8 {
    unsafe { read_volatile(r.add(o)) }
}
fn rd16(r: *mut u8, o: usize) -> u16 {
    unsafe { read_volatile(r.add(o) as *const u16) }
}
fn rd32(r: *mut u8, o: usize) -> u32 {
    unsafe { read_volatile(r.add(o) as *const u32) }
}
fn wr8(r: *mut u8, o: usize, v: u8) {
    unsafe { write_volatile(r.add(o), v) }
}
fn wr16(r: *mut u8, o: usize, v: u16) {
    unsafe { write_volatile(r.add(o) as *mut u16, v) }
}
fn wr32(r: *mut u8, o: usize, v: u32) {
    unsafe { write_volatile(r.add(o) as *mut u32, v) }
}

/// Wait up to `ms` milliseconds for `cond`: a short spin first (codec
/// verbs answer within microseconds), then in waits of a millisecond (a
/// boot module probes with interrupts off).
fn wait(r: *mut u8, ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..2000 {
        if cond() {
            return true;
        }
        let _ = rd32(r, GCTL);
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

/// How codec verbs reach the codecs.
struct Link {
    regs: *mut u8,
    /// CORB and RIRB (virtual addresses) and their entry counts; `None`
    /// once the immediate command registers are used instead.
    rings: Option<(*mut u32, *mut u32, usize, usize)>,
    rirb_rp: usize,
}

// SAFETY: the register window and the rings are not tied to a thread; the
// lock around a shared one keeps its users apart.
unsafe impl Send for Link {}

impl Link {
    /// Send `verb` to node `nid` of codec `cad`; the response, if any.
    fn cmd(&mut self, cad: u32, nid: u32, verb: u32) -> Option<u32> {
        let v = cad << 28 | (nid & 0x7f) << 20 | (verb & 0xfffff);
        if let Some(r) = self.ring_cmd(v) {
            return Some(r);
        }
        self.immediate(v)
    }

    fn ring_cmd(&mut self, v: u32) -> Option<u32> {
        let (corb, rirb, nc, nr) = self.rings?;
        let regs = self.regs;
        let wp = (rd16(regs, CORBWP) as usize & 0xff) + 1;
        let wp = wp % nc;
        unsafe { write_volatile(corb.add(wp), v) };
        fence(Ordering::SeqCst);
        wr16(regs, CORBWP, wp as u16);
        loop {
            let rp = self.rirb_rp;
            let ok = wait(regs, CMD_TIMEOUT_MS, || rd16(regs, RIRBWP) as usize & 0xff != rp);
            if !ok {
                log!("hda: CORB/RIRB do not answer; using immediate commands");
                self.rings = None;
                wr8(regs, CORBCTL, 0);
                wr8(regs, RIRBCTL, 0);
                return None;
            }
            self.rirb_rp = (rp + 1) % nr;
            // Acknowledge: the controller holds further commands after
            // RINTCNT responses until the flag is cleared.
            wr8(regs, RIRBSTS, 5);
            fence(Ordering::SeqCst);
            let (resp, ex) = unsafe {
                (read_volatile(rirb.add(self.rirb_rp * 2)), read_volatile(rirb.add(self.rirb_rp * 2 + 1)))
            };
            // Unsolicited responses (jack events) are not answers.
            if ex & 0x10 == 0 {
                return Some(resp);
            }
        }
    }

    fn immediate(&mut self, v: u32) -> Option<u32> {
        let regs = self.regs;
        if !wait(regs, CMD_TIMEOUT_MS, || rd16(regs, ICIS) & 1 == 0) {
            return None;
        }
        // Clear "result valid", then send.
        wr16(regs, ICIS, 2);
        wr32(regs, ICOI, v);
        wr16(regs, ICIS, 1);
        if !wait(regs, CMD_TIMEOUT_MS, || rd16(regs, ICIS) & 3 == 2) {
            return None;
        }
        let r = rd32(regs, ICII);
        wr16(regs, ICIS, 2);
        Some(r)
    }
}

/// A widget of an audio function group.
struct Widget {
    nid: u32,
    caps: u32,
    conns: Vec<u32>,
    pin_caps: u32,
    config: u32,
}

impl Widget {
    fn kind(&self) -> u32 {
        self.caps >> 20 & 0xf
    }
}

/// An audio function group and its widgets.
struct Group {
    cad: u32,
    afg: u32,
    widgets: Vec<Widget>,
    /// Default amplifier capabilities (for widgets without their own).
    out_amp: u32,
    in_amp: u32,
}

impl Group {
    fn widget(&self, nid: u32) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.nid == nid)
    }

    /// The path from `nid` to a DAC: nodes from the pin to the DAC, each
    /// with the connection index taken to the next.
    fn path(&self, nid: u32, depth: usize, out: &mut Vec<(u32, usize)>) -> bool {
        let Some(w) = self.widget(nid) else { return false };
        if w.kind() == W_OUTPUT {
            out.push((nid, 0));
            return true;
        }
        if depth == 0 || !matches!(w.kind(), W_PIN | W_MIXER | W_SELECTOR) {
            return false;
        }
        for (i, &c) in w.conns.iter().enumerate() {
            out.push((nid, i));
            if self.path(c, depth - 1, out) {
                return true;
            }
            out.pop();
        }
        false
    }
}

/// The source an input pin is (its default device), if it is one.
fn pin_source(w: &Widget) -> Option<u32> {
    if w.kind() != W_PIN || w.pin_caps & 1 << 5 == 0 || w.config >> 30 == 1 {
        return None;
    }
    match w.config >> 20 & 0xf {
        // Line in, aux.
        0x8 | 0x9 => Some(SOURCE_LINE),
        0xa => Some(SOURCE_MIC),
        _ => None,
    }
}

impl Group {
    /// The path from an ADC `nid` to an input pin of `source`: nodes from
    /// the ADC to the pin, each with the connection index taken.
    fn in_path(&self, nid: u32, source: u32, depth: usize, out: &mut Vec<(u32, usize)>) -> bool {
        let Some(w) = self.widget(nid) else { return false };
        if pin_source(w) == Some(source) {
            out.push((nid, 0));
            return true;
        }
        if depth == 0 || !matches!(w.kind(), W_INPUT | W_MIXER | W_SELECTOR) {
            return false;
        }
        for (i, &c) in w.conns.iter().enumerate() {
            out.push((nid, i));
            if self.in_path(c, source, depth - 1, out) {
                return true;
            }
            out.pop();
        }
        false
    }

    /// An ADC and its paths to each source it reaches.
    fn input_routes(&self) -> Option<(u32, Vec<(u32, Vec<(u32, usize)>)>)> {
        let mut best: Option<(u32, Vec<(u32, Vec<(u32, usize)>)>)> = None;
        for adc in self.widgets.iter().filter(|w| w.kind() == W_INPUT) {
            let mut routes = Vec::new();
            for src in [SOURCE_LINE, SOURCE_MIC] {
                let mut path = Vec::new();
                if self.in_path(adc.nid, src, 6, &mut path) {
                    routes.push((src, path));
                }
            }
            if routes.len() > best.as_ref().map_or(0, |b| b.1.len()) {
                best = Some((adc.nid, routes));
            }
        }
        best
    }
}

fn pin_name(config: u32) -> &'static str {
    match config >> 20 & 0xf {
        0 => "line out",
        1 => "speaker",
        2 => "headphone",
        _ => "output",
    }
}

/// Read a codec's widgets: the first audio function group.
fn read_group(l: &mut Link, cad: u32) -> Option<Group> {
    let nodes = l.cmd(cad, 0, GET_PARAM << 8 | P_NODES)?;
    let (start, count) = (nodes >> 16 & 0xff, nodes & 0xff);
    let afg = (start..start + count).find(|&n| l.cmd(cad, n, GET_PARAM << 8 | P_FG_TYPE).is_some_and(|t| t & 0xff == 1))?;
    l.cmd(cad, afg, SET_POWER << 8);
    let out_amp = l.cmd(cad, afg, GET_PARAM << 8 | P_OUT_AMP).unwrap_or(0);
    let in_amp = l.cmd(cad, afg, GET_PARAM << 8 | P_IN_AMP).unwrap_or(0);
    let sub = l.cmd(cad, afg, GET_PARAM << 8 | P_NODES)?;
    let (start, count) = (sub >> 16 & 0xff, sub & 0xff);
    let mut widgets = Vec::new();
    for nid in start..start + count {
        let caps = l.cmd(cad, nid, GET_PARAM << 8 | P_WIDGET_CAPS).unwrap_or(0);
        let mut conns = Vec::new();
        if caps & 1 << 8 != 0 {
            let len = l.cmd(cad, nid, GET_PARAM << 8 | P_CONN_LEN).unwrap_or(0);
            let long = len & 0x80 != 0;
            let n = (len & 0x7f) as usize;
            let per = if long { 2 } else { 4 };
            let mut prev = 0;
            let mut i = 0;
            while i < n.min(32) {
                let e = l.cmd(cad, nid, GET_CONN_LIST << 8 | i as u32).unwrap_or(0);
                for k in 0..per {
                    if i + k >= n {
                        break;
                    }
                    let (v, range) = if long {
                        (e >> (16 * k) & 0x7fff, e >> (16 * k) & 0x8000 != 0)
                    } else {
                        (e >> (8 * k) & 0x7f, e >> (8 * k) & 0x80 != 0)
                    };
                    // A range entry lists every node from the previous one.
                    if range && prev != 0 && v > prev {
                        conns.extend(prev + 1..=v.min(prev + 32));
                    } else {
                        conns.push(v);
                    }
                    prev = v;
                }
                i += per;
            }
        }
        let kind = caps >> 20 & 0xf;
        let (pin_caps, config) = if kind == W_PIN {
            (
                l.cmd(cad, nid, GET_PARAM << 8 | P_PIN_CAPS).unwrap_or(0),
                l.cmd(cad, nid, GET_CONFIG_DEFAULT << 8).unwrap_or(0),
            )
        } else {
            (0, 0)
        };
        widgets.push(Widget { nid, caps, conns, pin_caps, config });
    }
    Some(Group { cad, afg, widgets, out_amp, in_amp })
}

/// Set an amplifier to 0 dB (or its top, if lower), unmuted.
fn unmute(l: &mut Link, g: &Group, w: &Widget, output: bool, index: usize) {
    let present = if output { w.caps & 1 << 2 } else { w.caps & 1 << 1 };
    if present == 0 {
        return;
    }
    let caps = if w.caps & 1 << 3 != 0 {
        l.cmd(g.cad, w.nid, GET_PARAM << 8 | if output { P_OUT_AMP } else { P_IN_AMP }).unwrap_or(0)
    } else if output {
        g.out_amp
    } else {
        g.in_amp
    };
    let gain = (caps & 0x7f).min(caps >> 8 & 0x7f);
    let dir = if output { 1 << 15 } else { 1 << 14 };
    let payload = dir | 3 << 12 | (index as u32 & 0xf) << 8 | gain;
    l.cmd(g.cad, w.nid, SET_AMP << 16 | payload);
}

/// A codec's headphone jacks and the speakers that are quiet while one of
/// them is in use.
struct Jacks {
    cad: u32,
    /// Pins, and whether their sense has to be measured first.
    headphones: Vec<(u32, bool)>,
    speakers: Vec<u32>,
}

/// The jacks worth watching, if there are speakers to silence.
fn jacks(g: &Group) -> Option<Jacks> {
    let pins = |device: u32| {
        g.widgets.iter().filter(move |w| w.kind() == W_PIN && w.pin_caps & 1 << 4 != 0 && w.config >> 30 != 1 && w.config >> 20 & 0xf == device)
    };
    // Those that can tell (the pin: presence detect; the board: it is wired).
    let headphones: Vec<_> = pins(2).filter(|w| w.pin_caps & 1 << 2 != 0 && w.config & 1 << 8 == 0).map(|w| (w.nid, w.pin_caps & 1 << 1 != 0)).collect();
    let speakers: Vec<_> = pins(1).map(|w| w.nid).collect();
    (!headphones.is_empty() && !speakers.is_empty()).then_some(Jacks { cad: g.cad, headphones, speakers })
}

/// Look after the jacks until the module is unloaded.
fn watch(link: Arc<SpinLock<Link>>, j: Jacks) {
    let mut was = None;
    let mut failures = 0;
    while !thread::stopping() {
        let (mut plugged, mut failed) = (false, false);
        for &(pin, measure) in &j.headphones {
            if measure {
                link.lock().cmd(j.cad, pin, MEASURE_PIN_SENSE << 8);
                time::sleep_ms(10);
            }
            match link.lock().cmd(j.cad, pin, GET_PIN_SENSE << 8) {
                Some(v) if v != u32::MAX => plugged |= v >> 31 != 0,
                _ => failed = true,
            }
        }
        if thread::stopping() {
            return;
        }
        if failed {
            failures += 1;
            if failures == 3 {
                log!("hda: the codec no longer says whether headphones are plugged in");
                return;
            }
            time::sleep_ms(500);
            continue;
        }
        failures = 0;
        if was != Some(plugged) {
            for &pin in &j.speakers {
                link.lock().cmd(j.cad, pin, SET_PIN_CTL << 8 | if plugged { 0 } else { 0x40 });
            }
            log!("hda: headphones {}", if plugged { "plugged in: the speakers are off" } else { "not plugged in: the speakers are on" });
            was = Some(plugged);
            let tries = if plugged { TRY_VERBS.lock().clone() } else { Vec::new() };
            for (nid, verb) in tries {
                let r = link.lock().cmd(j.cad, nid, verb);
                log!("hda: node {nid:#x} verb {verb:05x}: {:#x}", r.unwrap_or(u32::MAX));
            }
        }
        time::sleep_ms(500);
    }
}

/// Find the output pins of a codec and route them to its DACs. Returns
/// a description of the paths.
fn route(l: &mut Link, g: &Group) -> Vec<String> {
    let mut pins: Vec<&Widget> = g
        .widgets
        .iter()
        .filter(|w| {
            w.kind() == W_PIN
                && w.pin_caps & 1 << 4 != 0
                // Port connectivity 1: nothing attached.
                && w.config >> 30 != 1
                && matches!(w.config >> 20 & 0xf, 0..=2)
        })
        .collect();
    // Line out first, then speakers, then headphones.
    pins.sort_by_key(|w| w.config >> 20 & 0xf);
    let mut out = Vec::new();
    for pin in pins {
        let mut path = Vec::new();
        if !g.path(pin.nid, 6, &mut path) {
            continue;
        }
        for &(nid, idx) in &path {
            let Some(w) = g.widget(nid) else { continue };
            // Power state control.
            if w.caps & 1 << 10 != 0 {
                l.cmd(g.cad, nid, SET_POWER << 8);
            }
            match w.kind() {
                W_OUTPUT => {
                    l.cmd(g.cad, nid, SET_FORMAT << 16 | FORMAT as u32);
                    l.cmd(g.cad, nid, SET_STREAM << 8 | TAG << 4);
                    unmute(l, g, w, true, 0);
                }
                W_PIN => {
                    if w.conns.len() > 1 {
                        l.cmd(g.cad, nid, SET_CONN_SELECT << 8 | idx as u32);
                    }
                    let hp = if w.config >> 20 & 0xf == 2 { 0x80 } else { 0 };
                    l.cmd(g.cad, nid, SET_PIN_CTL << 8 | 0x40 | hp);
                    if w.pin_caps & 1 << 16 != 0 {
                        l.cmd(g.cad, nid, SET_EAPD << 8 | 2);
                    }
                    unmute(l, g, w, true, 0);
                }
                W_SELECTOR => {
                    l.cmd(g.cad, nid, SET_CONN_SELECT << 8 | idx as u32);
                    unmute(l, g, w, true, 0);
                }
                W_MIXER => {
                    unmute(l, g, w, false, idx);
                    unmute(l, g, w, true, 0);
                }
                _ => {}
            }
        }
        let chain: Vec<String> = path.iter().map(|&(n, _)| alloc::format!("{n:#x}")).collect();
        out.push(alloc::format!("{} {}", pin_name(pin.config), chain.join(" <- ")));
    }
    out
}

/// The output stream: the ring the mixer fills.
pub struct Output {
    regs: *mut u8,
    sd: usize,
    bdl: u64,
    ring: u64,
    running: bool,
    /// CORB, RIRB, the BDL and the ring.
    mem: Dma,
}

unsafe impl Send for Output {}

impl Output {
    fn reset_stream(&self) {
        sd_reset(self.regs, self.sd);
    }
}

impl audio::Output for Output {
    /// The ring of interleaved stereo samples.
    fn ring(&mut self) -> &mut [i16] {
        let p = self.mem.ptr((self.ring - self.mem.base) as usize);
        unsafe { core::slice::from_raw_parts_mut(p as *mut i16, RING_FRAMES * 2) }
    }

    /// The frame the hardware plays next (from the link position).
    fn position(&self) -> usize {
        (rd32(self.regs, self.sd + SD_LPIB) as usize % RING_BYTES) / 4
    }

    fn running(&self) -> bool {
        self.running
    }

    fn rate(&self) -> u32 {
        48000
    }

    /// Start playing the ring from frame 0 (the caller has filled it).
    fn start(&mut self) {
        sd_start(self.regs, self.sd, self.bdl, TAG);
        self.running = true;
    }

    fn stop(&mut self) {
        sd_stop(self.regs, self.sd);
        self.running = false;
    }

    fn diag(&self) -> String {
        sd_diag(self.regs, self.sd)
    }
}

fn sd_reset(r: *mut u8, sd: usize) {
    let ctl = rd32(r, sd + SD_CTL);
    wr32(r, sd + SD_CTL, ctl & !SD_CTL_RUN);
    wait(r, 10, || rd32(r, sd + SD_CTL) & SD_CTL_RUN == 0);
    wr32(r, sd + SD_CTL, (rd32(r, sd + SD_CTL) & 0xff_ffff) | SD_CTL_SRST);
    wait(r, 10, || rd32(r, sd + SD_CTL) & SD_CTL_SRST != 0);
    wr32(r, sd + SD_CTL, rd32(r, sd + SD_CTL) & 0xff_ffff & !SD_CTL_SRST);
    wait(r, 10, || rd32(r, sd + SD_CTL) & SD_CTL_SRST == 0);
    // Clear the status bits (write 1 to clear).
    wr8(r, sd + SD_STS, 0x1c);
}

/// Run stream descriptor `sd` over the ring its BDL describes, from the
/// start.
fn sd_start(r: *mut u8, sd: usize, bdl: u64, tag: u32) {
    sd_reset(r, sd);
    wr32(r, sd + SD_BDPL, bdl as u32);
    wr32(r, sd + SD_BDPU, (bdl >> 32) as u32);
    wr32(r, sd + SD_CBL, RING_BYTES as u32);
    wr16(r, sd + SD_LVI, BDL_ENTRIES as u16 - 1);
    wr16(r, sd + SD_FMT, FORMAT);
    // Stream number in bits 23:20, no interrupts.
    let ctl = rd32(r, sd + SD_CTL) & 0xff_ffff & !(0xf << 20 | 0x1c);
    wr32(r, sd + SD_CTL, ctl | tag << 20);
    fence(Ordering::SeqCst);
    wr32(r, sd + SD_CTL, rd32(r, sd + SD_CTL) & 0xff_ffff | SD_CTL_RUN);
}

fn sd_stop(r: *mut u8, sd: usize) {
    wr32(r, sd + SD_CTL, rd32(r, sd + SD_CTL) & 0xff_ffff & !SD_CTL_RUN);
}

fn sd_diag(r: *mut u8, sd: usize) -> String {
    alloc::format!(
        "stream ctl {:#x} sts {:#x} lpib {} cbl {}, gctl {:#x} intsts {:#x}",
        rd32(r, sd + SD_CTL),
        rd8(r, sd + SD_STS),
        rd32(r, sd + SD_LPIB),
        rd32(r, sd + SD_CBL),
        rd32(r, GCTL),
        rd32(r, 0x24)
    )
}

/// The ring's buffer descriptor list (at `b`): the ring in equal parts.
fn fill_bdl(b: *mut u32, ring: u64) {
    let part = RING_BYTES / BDL_ENTRIES;
    for i in 0..BDL_ENTRIES {
        let a = ring + (i * part) as u64;
        unsafe {
            write_volatile(b.add(i * 4), a as u32);
            write_volatile(b.add(i * 4 + 1), (a >> 32) as u32);
            write_volatile(b.add(i * 4 + 2), part as u32);
            write_volatile(b.add(i * 4 + 3), 0);
        }
    }
}

/// The input stream: the ring the ADC records into.
pub struct Input {
    regs: *mut u8,
    sd: usize,
    bdl: u64,
    ring: u64,
    running: bool,
    link: Arc<SpinLock<Link>>,
    group: Group,
    adc: u32,
    /// The path from the ADC to each source's pin.
    routes: Vec<(u32, Vec<(u32, usize)>)>,
    source: u32,
    /// The BDL and the ring.
    mem: Dma,
}

unsafe impl Send for Input {}

impl audio::Input for Input {
    fn ring(&self) -> &[i16] {
        let p = self.mem.ptr((self.ring - self.mem.base) as usize);
        unsafe { core::slice::from_raw_parts(p as *const i16, RING_FRAMES * 2) }
    }

    /// The frame the ADC records next.
    fn position(&self) -> usize {
        (rd32(self.regs, self.sd + SD_LPIB) as usize % RING_BYTES) / 4
    }

    fn running(&self) -> bool {
        self.running
    }

    fn rate(&self) -> u32 {
        48000
    }

    fn start(&mut self) {
        unsafe { core::ptr::write_bytes(self.mem.ptr((self.ring - self.mem.base) as usize), 0, RING_BYTES) };
        sd_start(self.regs, self.sd, self.bdl, TAG_IN);
        self.running = true;
    }

    fn stop(&mut self) {
        sd_stop(self.regs, self.sd);
        self.running = false;
    }

    fn sources(&self) -> u32 {
        self.routes.iter().fold(0, |a, r| a | r.0)
    }

    /// Route the ADC to the pin of `source`, or of the other source when
    /// the codec lacks it.
    fn set_source(&mut self, source: u32) -> u32 {
        let source = if source == 0 { self.source } else { source };
        let Some(i) = self.routes.iter().position(|r| r.0 == source).or(if self.routes.is_empty() { None } else { Some(0) }) else {
            return 0;
        };
        let (src, path) = (self.routes[i].0, self.routes[i].1.clone());
        let (l, g) = (&mut *self.link.lock(), &self.group);
        for &(nid, idx) in &path {
            let Some(w) = g.widget(nid) else { continue };
            if w.caps & 1 << 10 != 0 {
                l.cmd(g.cad, nid, SET_POWER << 8);
            }
            match w.kind() {
                W_INPUT => {
                    if w.conns.len() > 1 {
                        l.cmd(g.cad, nid, SET_CONN_SELECT << 8 | idx as u32);
                    }
                    l.cmd(g.cad, nid, SET_FORMAT << 16 | FORMAT as u32);
                    l.cmd(g.cad, nid, SET_STREAM << 8 | TAG_IN << 4);
                    unmute(l, g, w, false, idx);
                    if idx != 0 {
                        unmute(l, g, w, false, 0);
                    }
                }
                W_SELECTOR => {
                    l.cmd(g.cad, nid, SET_CONN_SELECT << 8 | idx as u32);
                    unmute(l, g, w, false, idx);
                    unmute(l, g, w, true, 0);
                }
                W_MIXER => {
                    unmute(l, g, w, false, idx);
                    unmute(l, g, w, true, 0);
                }
                W_PIN => {
                    // Input enabled; a microphone gets 80 % bias.
                    let vref = if src == SOURCE_MIC && w.pin_caps & 1 << 12 != 0 { 4 } else { 0 };
                    l.cmd(g.cad, nid, SET_PIN_CTL << 8 | 0x20 | vref);
                    unmute(l, g, w, false, 0);
                }
                _ => {}
            }
        }
        self.source = src;
        src
    }

    fn diag(&self) -> String {
        alloc::format!("ADC {:#x}, source {}, {}", self.adc, self.source, sd_diag(self.regs, self.sd))
    }
}

/// Whether the function is the sound for a graphics card's HDMI and
/// DisplayPort outputs: the card's display is function 0.
fn of_graphics_card(dev: &pci::Device) -> bool {
    let first = pci::Device(rs2_ddk::PciDevice { func: 0, ..dev.0 });
    dev.func != 0 && first.read(0x08) >> 24 == 3
}

/// The first sound device that comes up is used: decline when there is
/// one, else bring the controller up and hand it to the mixer.
fn probe(dev: &pci::Device) -> bool {
    // Gone since the bus was scanned: a graphics card whose power was cut.
    if dev.read(0) as u16 == 0xffff {
        return false;
    }
    if audio::present() {
        log!("hda {}: another sound device is in use", dev.bdf());
        return false;
    }
    // Such a one has only digital pins, which are not driven here. Its
    // registers are not even read: with an RTX 4050 Laptop, started without
    // another system before, the PC stopped right here (2027-01-01).
    if of_graphics_card(dev) {
        log!("hda {}: {:04x}:{:04x} is a graphics card's HDMI sound; left alone", dev.bdf(), dev.vendor, dev.device);
        return false;
    }
    // 04.01 is any older sound chip too. HD Audio has its registers in
    // memory, the AC'97 controllers of Intel's chipsets had I/O ports.
    if dev.class == 4 && dev.subclass == 1 {
        if dev.vendor != 0x8086 || dev.read(0x10) & 1 != 0 {
            return false;
        }
        // (A Zenbook UX8402 stopped right here when it started, 2027-01-02.
        // The same steps do no harm once the system runs, so during boot
        // they wait.)
        if rs2_ddk::kernel::cmdline_has("nohdadsp") {
            log!("hda {}: {:04x}:{:04x} has an audio DSP; left alone (nohdadsp)", dev.bdf(), dev.vendor, dev.device);
            return false;
        }
        if rs2_ddk::kernel::probe_later() {
            return false;
        }
        // Out of D3.
        if !step(1, "power state") {
            return false;
        }
        if let Some(pm) = dev.find_cap(1) {
            let v = dev.read16(pm + 4);
            log!("hda {}: {:04x}:{:04x}, power state D{}", dev.bdf(), dev.vendor, dev.device, v & 3);
            if v & 3 != 0 {
                dev.write16(pm + 4, v & !3);
                time::delay_ms(10);
            }
        }
    }
    match bring_up(dev) {
        Some((out, inp, to_watch)) => {
            let regs = out.regs;
            if audio::register(out, inp) {
                RUNNING.lock().push(regs as usize);
                // (Only now: the rings are freed when it is not taken.)
                if let Some((link, j)) = to_watch {
                    thread::spawn("hda jacks", move || watch(link, j));
                }
                true
            } else {
                quiet(regs);
                false
            }
        }
        None => false,
    }
}

/// Bring up an HDA controller: the output stream if a codec has an
/// output path, and the input stream if one has an input path.
#[allow(clippy::type_complexity)]
fn bring_up(dev: &pci::Device) -> Option<(Output, Option<Input>, Option<(Arc<SpinLock<Link>>, Jacks)>)> {
    // Registers only, no bus mastering yet: a controller whose driver ended
    // without stopping it would go on playing from that driver's memory.
    if !step(2, "command register") {
        return None;
    }
    dev.write(0x04, dev.read(0x04) & 0xffff & !(1 << 2) | 2 | 1 << 10);
    let bar = dev.bar(0);
    if bar == 0 {
        return None;
    }
    // Intel: traffic class 0 for the controller's DMA (TCSEL), as the
    // ICH data sheets ask, against clicks.
    // (Those with a DSP have their power gating there.)
    if dev.0.vendor == 0x8086 && dev.0.subclass == 3 {
        let v = dev.read(0x44);
        dev.write(0x44, v & !7);
    }
    let regs = rs2_ddk::mmio_map(bar, 0x4000);
    if regs.is_null() {
        log!("hda {}: cannot map BAR 0 at {bar:#x}", dev.bdf());
        return None;
    }
    log!("hda {}: registers at {bar:#x}", dev.bdf());
    if !step(3, "read the first register") {
        return None;
    }
    let gcap = rd16(regs, GCAP);
    if gcap == 0xffff {
        log!("hda {}: its registers do not answer", dev.bdf());
        return None;
    }
    let (iss, oss) = ((gcap >> 8 & 0xf) as usize, (gcap >> 12 & 0xf) as usize);
    let ok64 = gcap & 1 != 0;
    let name = alloc::format!("hda {}: {:04x}:{:04x} HDA {}.{}", dev.bdf(), dev.0.vendor, dev.0.device, rd8(regs, VMAJ), rd8(regs, VMIN));
    if oss == 0 {
        log!("{name}: no output streams");
        return None;
    }
    // Controller reset: CRST low, then high; the codecs then announce
    // themselves in STATESTS.
    log!("{name}: capabilities {gcap:#x}, control {:#x}", rd32(regs, GCTL));
    if !step(4, "interrupts and rings off, into reset") {
        return None;
    }
    wr32(regs, INTCTL, 0);
    wr8(regs, CORBCTL, 0);
    wr8(regs, RIRBCTL, 0);
    wr32(regs, GCTL, rd32(regs, GCTL) & !1);
    if !wait(regs, 100, || rd32(regs, GCTL) & 1 == 0) {
        log!("{name}: does not enter reset");
        return None;
    }
    if !step(5, "bus mastering") {
        return None;
    }
    dev.enable();
    // Intel's with a DSP: no clock gating of its own (CGCTL.MISCBDCGE) while
    // it comes out of reset, or it may not find the codecs.
    let gating = (dev.0.vendor == 0x8086 && dev.0.subclass == 1).then(|| dev.read(0x48));
    if let Some(v) = gating {
        dev.write(0x48, v & !(1 << 6));
    }
    time::delay_ms(1);
    if !step(6, "out of reset") {
        return None;
    }
    wr32(regs, GCTL, rd32(regs, GCTL) | 1);
    if !wait(regs, 100, || rd32(regs, GCTL) & 1 != 0) {
        log!("{name}: does not leave reset");
        return None;
    }
    wait(regs, 100, || rd16(regs, STATESTS) & 0x7fff != 0);
    // Give late codecs the rest of their 521 us.
    time::delay_ms(2);
    if let Some(v) = gating {
        dev.write(0x48, v);
    }
    let codecs = rd16(regs, STATESTS) & 0x7fff;
    log!("{name}: out of reset, codecs {codecs:#x}");
    wr16(regs, STATESTS, codecs);
    if codecs == 0 {
        log!("{name}: no codecs");
        return None;
    }
    // DMA memory below 4 GB unless the controller does 64-bit
    // addresses: CORB (1 KB) and RIRB (2 KB) on one page, the BDL on
    // another, then the ring.
    let limit = if ok64 { u64::MAX } else { 0xffff_ffff };
    let pages = 2 + RING_BYTES / PAGE;
    let Some(mem) = Dma::below(pages * PAGE, limit) else {
        log!("{name}: out of memory");
        quiet(regs);
        return None;
    };
    let m = mem.base;
    let (corb, rirb, bdl, ring) = (m, m + 1024, m + PAGE as u64, m + 2 * PAGE as u64);
    if !step(7, "command rings") {
        quiet(regs);
        return None;
    }
    let rings = setup_rings(regs, mem.ptr(0) as *mut u32, mem.ptr(1024) as *mut u32, corb, rirb);
    let mut link = Link { regs, rings, rirb_rp: 0 };
    let mut out = None;
    let mut watched = None;
    let mut input: Option<(Group, u32, Vec<(u32, Vec<(u32, usize)>)>)> = None;
    for cad in 0..15u32 {
        if codecs & 1 << cad == 0 {
            continue;
        }
        if !step(8, "a codec's ID") {
            break;
        }
        let Some(id) = link.cmd(cad, 0, GET_PARAM << 8 | P_VENDOR) else {
            log!("{name}: codec {cad} does not answer");
            continue;
        };
        log!("{name}: codec {cad} is {id:08x}");
        // The integrated graphics' HDMI sound: only digital pins, and it
        // does not answer while the display's power is off.
        if id >> 16 == 0x8086 || id == u32::MAX {
            continue;
        }
        if !step(9, "its widgets") {
            break;
        }
        let Some(g) = read_group(&mut link, cad) else {
            log!("{name}: codec {cad} {:04x}:{:04x}: no audio function group", id >> 16, id & 0xffff);
            continue;
        };
        if !step(10, "its output paths") {
            break;
        }
        let sub = link.cmd(cad, g.afg, GET_SUBSYSTEM << 8).unwrap_or(0);
        quirks(&mut link, cad, id, sub);
        let paths = route(&mut link, &g);
        let ins = if iss > 0 && input.is_none() { g.input_routes() } else { None };
        let in_text = match &ins {
            Some((adc, routes)) => routes
                .iter()
                .map(|(src, p)| {
                    let chain: Vec<String> = p.iter().map(|&(n, _)| alloc::format!("{n:#x}")).collect();
                    alloc::format!("{} {}", if *src == SOURCE_MIC { "mic in" } else { "line in" }, chain.join(" -> "))
                })
                .collect::<Vec<_>>()
                .join(", ")
                + &alloc::format!(" (ADC {adc:#x})"),
            None => String::from("no input path"),
        };
        log!(
            "{name}: codec {cad} {:04x}:{:04x}, function group {:#x}, {} widgets: {}; {in_text}",
            id >> 16,
            id & 0xffff,
            g.afg,
            g.widgets.len(),
            if paths.is_empty() { String::from("no output path") } else { paths.join(", ") }
        );
        // What a codec that stays silent needs depends on the machine: its
        // ID, and what each pin is wired to.
        let pins: Vec<String> = g.widgets.iter().filter(|w| w.kind() == W_PIN && w.config >> 30 != 1).map(|w| alloc::format!("{:#x}={:08x}", w.nid, w.config)).collect();
        log!("{name}: codec {cad}: machine {sub:08x}, pins {}", pins.join(" "));
        if !paths.is_empty() && out.is_none() {
            out = Some(());
            watched = jacks(&g);
        }
        if let Some((adc, routes)) = ins {
            input = Some((g, adc, routes));
        }
    }
    if out.is_none() {
        quiet(regs);
        return None;
    }
    if !step(11, "the streams") {
        quiet(regs);
        return None;
    }
    fill_bdl(mem.ptr(PAGE) as *mut u32, ring);
    let sd = SD_BASE + iss * 0x20;
    let o = Output { regs, sd, bdl, ring, running: false, mem };
    o.reset_stream();
    let link = Arc::new(SpinLock::new(link));
    let to_watch = watched.map(|j| (link.clone(), j));
    // The input: its BDL page and ring.
    let inp = input.and_then(|(group, adc, routes)| {
        let mem = Dma::below(PAGE + RING_BYTES, limit)?;
        let (bdl, ring) = (mem.base, mem.base + PAGE as u64);
        fill_bdl(mem.ptr(0) as *mut u32, ring);
        let mut i = Input { regs, sd: SD_BASE, bdl, ring, running: false, link, group, adc, routes, source: SOURCE_LINE, mem };
        sd_reset(regs, SD_BASE);
        i.set_source(SOURCE_LINE);
        Some(i)
    });
    Some((o, inp, to_watch))
}

/// Program and start the CORB and RIRB; `None` if they cannot be set up
/// (the immediate command registers are used then).
fn setup_rings(regs: *mut u8, corb_v: *mut u32, rirb_v: *mut u32, corb: u64, rirb: u64) -> Option<(*mut u32, *mut u32, usize, usize)> {
    fn size(cap: u8) -> Option<(u8, usize)> {
        [(2u8, 256usize), (1, 16), (0, 2)].into_iter().find(|&(code, _)| cap >> 4 & 1 << code != 0)
    }
    let (cs, nc) = size(rd8(regs, CORBSIZE))?;
    let (rs, nr) = size(rd8(regs, RIRBSIZE))?;
    wr8(regs, CORBSIZE, (rd8(regs, CORBSIZE) & !3) | cs);
    wr8(regs, RIRBSIZE, (rd8(regs, RIRBSIZE) & !3) | rs);
    wr32(regs, CORBLBASE, corb as u32);
    wr32(regs, CORBUBASE, (corb >> 32) as u32);
    wr32(regs, RIRBLBASE, rirb as u32);
    wr32(regs, RIRBUBASE, (rirb >> 32) as u32);
    // Read pointer reset: some controllers show the bit until it is
    // cleared, others clear it at once.
    wr16(regs, CORBRP, 0x8000);
    wait(regs, 1, || rd16(regs, CORBRP) & 0x8000 != 0);
    wr16(regs, CORBRP, 0);
    wait(regs, 1, || rd16(regs, CORBRP) & 0x8000 == 0);
    wr16(regs, CORBWP, 0);
    wr16(regs, RIRBWP, 0x8000);
    // A response interrupt after every response (the controller's
    // interrupt itself stays off, INTCTL.GIE clear): the status flag it
    // sets is what lets the next command through.
    wr16(regs, RINTCNT, 1);
    wr8(regs, CORBCTL, 2);
    wr8(regs, RIRBCTL, 3);
    Some((corb_v, rirb_v, nc, nr))
}
