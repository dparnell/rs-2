//! The second built-in panel (the ASUS Zenbook Duo's lower screen): port
//! B, transcoder and pipe B, which the firmware leaves dark.
//!
//! It runs at the upper panel's link rate, so that it can share the PLL
//! the firmware started for it, which nothing here changes. The panel's
//! power and backlight are the embedded controller's, not the display
//! engine's: nothing here touches them. The order of the steps is that of
//! Linux's i915 (`tgl_ddi_pre_enable_dp`, `hsw_crtc_enable`).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use rs2_ddk::sync::SpinLock;

use crate::{dp, kms, os, wait, Mmio};

const PORT: u32 = 1;
const ON: u32 = 1 << 31;
const DPLL_ENABLE: u32 = 0x4_6010;
const PORT_CLOCKS: u32 = 0x16_4280;
const DPLL_CFG: [u32; 2] = [0x16_4284, 0x16_428c];
const IO_POWER: u32 = 0x4_5454;
const TRANS_CLK_SEL: u32 = 0x4_6144;
const DDI_BUF: u32 = 0x6_4100;
const TRANS_DDI: u32 = 0x6_1400;
const TRANS_MSA: u32 = 0x6_1410;
const DP_TP: u32 = 0x6_1540;
const DP_TP_STATUS: u32 = 0x6_1544;
const TRANSCONF: u32 = 0x7_1008;
const LINETIME: u32 = 0x4_5274;
const PHY: u32 = 0x6_c000;
/// Live state of the panels' hot-plug lines (A is bit 16).
const HOTPLUG: u32 = 0xc_4000;
/// From pipe A's registers to pipe B's.
const B: u32 = 0x1000;

/// Swing, scaling, cursor and post cursor of the PHY for each DisplayPort
/// level up to HBR2 (`_adlp_combo_phy_trans_dp_hbr2_hbr3`).
const LEVELS: [(u32, u32, u32, u32); 10] = [
    (0xa, 0x35, 0x3f, 0x00),
    (0xa, 0x4f, 0x37, 0x08),
    (0xc, 0x71, 0x30, 0x0f),
    (0x6, 0x7f, 0x2b, 0x14),
    (0xa, 0x4c, 0x3f, 0x00),
    (0xc, 0x73, 0x34, 0x0b),
    (0x6, 0x7f, 0x30, 0x0f),
    (0xc, 0x63, 0x3f, 0x00),
    (0x6, 0x7f, 0x38, 0x07),
    (0x6, 0x7f, 0x3f, 0x00),
];

/// A panel's timing, from its EDID.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub khz: u32,
    /// Shown, sync's start and end, total.
    pub h: [u32; 4],
    pub v: [u32; 4],
    hplus: bool,
    vplus: bool,
}

/// The EDID's first detailed timing.
fn timing(e: &[u8]) -> Option<Timing> {
    let sum = e.get(..128)?.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    let d: Vec<u32> = e[54..72].iter().map(|b| *b as u32).collect();
    if sum != 0 || e[..2] != [0, 0xff] || d[0] | d[1] == 0 {
        return None;
    }
    let (ha, hb) = (d[2] | (d[4] & 0xf0) << 4, d[3] | (d[4] & 0xf) << 8);
    let (va, vb) = (d[5] | (d[7] & 0xf0) << 4, d[6] | (d[7] & 0xf) << 8);
    let (hs, hw) = (ha + (d[8] | (d[11] & 0xc0) << 2), d[9] | (d[11] & 0x30) << 4);
    let (vs, vw) = (va + (d[10] >> 4 | (d[11] & 0xc) << 2), d[10] & 0xf | (d[11] & 3) << 4);
    Some(Timing { khz: (d[0] | d[1] << 8) * 10, h: [ha, hs, hs + hw, ha + hb], v: [va, vs, vs + vw, va + vb], hplus: d[17] & 2 != 0, vplus: d[17] & 4 != 0 })
}

struct Lower {
    m: Mmio,
    t: Timing,
    caps: Vec<u8>,
    aux_was_off: bool,
    on: bool,
}

static LOWER: SpinLock<Option<Lower>> = SpinLock::new(None);
static PIPES: AtomicU32 = AtomicU32::new(1);

/// How many pipes show the desktop: 2 while the lower screen is on.
pub fn pipes() -> u32 {
    PIPES.load(Ordering::Relaxed)
}

fn rmw(m: &Mmio, r: u32, clear: u32, set: u32) {
    m.w(r, m.r(r) & !clear | set);
}

/// The PHY's output for the lanes' levels (two bits of swing, two of
/// pre-emphasis each).
fn levels(m: &Mmio, lanes: u32, want: &[u8; 4]) {
    // The first lane's registers are read, the group's written.
    let (group, lane) = (PHY + 0x680, |l: u32| PHY + 0x880 + l * 0x100);
    m.w(PHY + 0x604, m.r(PHY + 0x804) | 1 << 26);
    for l in 0..4 {
        let load = if lanes == 4 { l >= 1 } else { l == 1 || l == 2 };
        rmw(m, lane(l) + 0x10, ON, if load { ON } else { 0 });
    }
    rmw(m, PHY + 0x14, 0, 3);
    m.w(group + 0x14, m.r(lane(0) + 0x14) & !ON);
    rmw(m, PHY + 0x28, 3 << 2, 0);
    let dw5 = m.r(lane(0) + 0x14) & !(7 << 18 | 7 << 3 | 3 << 29);
    m.w(group + 0x14, dw5 | 2 << 18 | 6 << 3 | 1 << 29);
    for l in 0..4 {
        let w = want[l as usize % lanes as usize];
        let (swing, emphasis) = ((w & 3) as usize, (w >> 2 & 3) as usize);
        let (sel, scale, cursor, post) = LEVELS[([0, 4, 7, 9][swing] + emphasis).min(9)];
        rmw(m, lane(l) + 0x08, 1 << 15 | 7 << 11 | 0xff, (sel >> 3) << 15 | (sel & 7) << 11 | 0x98);
        rmw(m, lane(l) + 0x10, 0x3_ffff, post << 12 | cursor);
        rmw(m, lane(l) + 0x1c, 0x7f << 24, scale << 24);
    }
    m.w(group + 0x14, m.r(lane(0) + 0x14) | ON);
}

/// What the panel asks for on each lane, and whether all have `bits`.
fn link(m: &Mmio, lanes: u32, bits: u8) -> Result<([u8; 4], bool, Vec<u8>), u32> {
    let s = dp::read(m, PORT, 0x202, 6)?;
    let lane = |at: usize, l: u32| s[at + l as usize / 2] >> (4 * (l & 1)) & 0xf;
    let ok = (0..lanes).all(|l| lane(0, l) & bits == bits) && (bits == 1 || s[2] & 1 != 0);
    Ok(([0, 1, 2, 3].map(|l| lane(4, l)), ok, s))
}

/// Link training: clock recovery, then equalization.
fn train(m: &Mmio, lanes: u32, rate: u8, pattern3: bool) -> Result<(), u32> {
    let sets = |want: &[u8; 4]| -> Vec<u8> {
        (0..lanes as usize).map(|l| { let (s, e) = (want[l] & 3, want[l] >> 2 & 3); s | e << 3 | ((s == 3) as u8) << 2 | ((s + e >= 3) as u8) << 5 }).collect()
    };
    dp::write(m, PORT, 0x100, &[rate, 0x80 | lanes as u8])?;
    dp::write(m, PORT, 0x107, &[0, 1])?;
    let mut want = [0u8; 4];
    levels(m, lanes, &want);
    m.w(DP_TP, ON | 1 << 18);
    m.w(DDI_BUF, ON | (lanes - 1) << 1);
    wait(|| m.r(DDI_BUF) & 1 << 7 == 0, 2);
    for (pattern, hard, bits, tries) in [(0x21u8, 0, 1u8, 10), (if pattern3 { 0x23 } else { 0x22 }, if pattern3 { 4 } else { 1 }, 7, 6)] {
        rmw(m, DP_TP, 7 << 8, hard << 8);
        let mut body = alloc::vec![pattern];
        body.extend(sets(&want));
        dp::write(m, PORT, 0x102, &body)?;
        let mut done = false;
        for _ in 0..tries {
            wait(|| false, 1);
            let (next, ok, _) = link(m, lanes, bits)?;
            if ok {
                done = true;
                break;
            }
            want = next;
            levels(m, lanes, &want);
            dp::write(m, PORT, 0x103, &sets(&want))?;
        }
        if !done {
            crate::println!("xegfx: lower screen: link training (pattern {pattern:#x}) failed: {:x?}", dp::read(m, PORT, 0x200, 8));
            let _ = dp::write(m, PORT, 0x102, &[0]);
            return Err(0);
        }
    }
    rmw(m, DP_TP, 7 << 8, 2 << 8);
    wait(|| m.r(DP_TP_STATUS) & 1 << 25 != 0, 2);
    dp::write(m, PORT, 0x102, &[0])?;
    rmw(m, DP_TP, 7 << 8, 3 << 8);
    crate::println!("xegfx: lower screen: link trained, {lanes} lanes at {} Mbit/s, levels {want:x?}", rate as u32 * 270);
    Ok(())
}

/// Look for a dark panel on port B: its size. Nothing is lit yet.
pub fn find(m: Mmio) -> Option<(u32, u32)> {
    if m.r(DDI_BUF) & ON != 0 || m.r(TRANSCONF) & ON != 0 {
        return None;
    }
    // (Somebody may have turned it off: then only ASUS's firmware brings
    // it back.)
    if !plugged(&m) && !(crate::ASUS.load(Ordering::Relaxed) && powered(&m)) {
        return None;
    }
    let aux_was_off = dp::aux_power(&m, PORT, true);
    let caps = dp::read(&m, PORT, 0, 16);
    let t = dp::edid(&m, PORT).ok().and_then(|e| timing(&e));
    let (Ok(caps), Some(t)) = (caps, t) else {
        crate::println!("xegfx: lower screen: something is on port B, but no panel answers");
        if aux_was_off {
            dp::aux_power(&m, PORT, false);
        }
        return None;
    };
    let size = (t.h[0], t.v[0]);
    *LOWER.lock() = Some(Lower { m, t, caps, aux_was_off, on: false });
    Some(size)
}

/// When the panel's power was last turned off.
static OFF_AT: AtomicU64 = AtomicU64::new(0);

/// Whether a panel holds the hot plug line.
pub fn plugged(m: &Mmio) -> bool {
    m.r(HOTPLUG) & 1 << 17 != 0
}

/// Have the firmware turn the panel's power and light on, and wait for it.
/// What ASUS calls the second screen's power is the panel's own: without
/// it the port looks empty.
fn powered(m: &Mmio) -> bool {
    rs2_ddk::acpi::second_screen(true);
    // (Turned off just now, it may still look plugged in.)
    while os::uptime_ms() < OFF_AT.load(Ordering::Relaxed) + 1500 {
        os::sleep_ms(10);
    }
    let wait = |ms: u64| {
        let t0 = os::uptime_ms();
        while !plugged(m) && os::uptime_ms() - t0 < ms {
            os::sleep_ms(10);
        }
        plugged(m)
    };
    if wait(1500) {
        return true;
    }
    // One that turned itself off (a bad signal does that) is still on to
    // the firmware: off and on again.
    crate::println!("xegfx: lower screen: no sign of the panel; its power off and on");
    rs2_ddk::acpi::second_screen(false);
    os::sleep_ms(1500);
    rs2_ddk::acpi::second_screen(true);
    wait(3000)
}

/// Light it; its plane shows nothing yet.
pub fn on() -> bool {
    let Some((m, t, caps)) = LOWER.lock().as_ref().map(|l| (l.m, l.t, l.caps.clone())) else { return false };
    if !powered(&m) {
        crate::println!("xegfx: lower screen: no power");
        return false;
    }
    if let Err(e) = bring_up(m, t, &caps) {
        crate::println!("xegfx: lower screen: {e}");
        dark(&m);
        return false;
    }
    if let Some(l) = LOWER.lock().as_mut() {
        l.on = true;
    }
    PIPES.store(2, Ordering::Relaxed);
    true
}

pub fn off() {
    PIPES.store(1, Ordering::Relaxed);
    let Some(m) = LOWER.lock().as_mut().filter(|l| l.on).map(|l| { l.on = false; l.m }) else { return };
    dark(&m);
    rs2_ddk::acpi::second_screen(false);
    OFF_AT.store(os::uptime_ms(), Ordering::Relaxed);
}

fn bring_up(m: Mmio, t: Timing, caps: &[u8]) -> Result<(), &'static str> {
    let _ = dp::write(&m, PORT, 0x600, &[1]);
    // The upper panel's PLL: which one, and its rate.
    let clocks = m.r(PORT_CLOCKS);
    let pll = clocks & 3;
    if clocks & 1 << 10 != 0 || pll > 1 || m.r(DPLL_ENABLE + 4 * pll) & 3 << 30 != 3 << 30 {
        return Err("the upper panel's clock is not one to share");
    }
    // (From its pixel clock and the link's ratio: the panel names its rate
    // by a number in a table of its own.)
    let upper = dp::edid(&m, 0).ok().and_then(|e| timing(&e)).ok_or("the upper panel's pixel clock is not known")?;
    let ratio = (m.r(0x6_0040) as u64, m.r(0x6_0044) as u64);
    let rate = ((upper.khz as u64 * ratio.1 * 10).checked_div(ratio.0 * 27_000).unwrap_or(0) + 5) / 10;
    if ![6, 10, 20].contains(&rate) {
        crate::println!("xegfx: lower screen: {upper:?}, ratio {ratio:x?}");
        return Err("the upper panel's link rate is not one of DisplayPort's");
    }
    let rate = rate as u8;
    let lanes = (caps[2] & 0x1f) as u32;
    // Symbols a second on each lane, in thousands (one byte each).
    let link_khz = rate as u64 * 27_000;
    if rate > caps[1] || ![1, 2, 4].contains(&lanes) || t.khz as u64 * 24 > link_khz * 8 * lanes as u64 * 95 / 100 {
        crate::println!("xegfx: lower screen: link rate {rate:#x}, its capabilities {caps:x?}, {t:?}");
        return Err("it cannot use the upper panel's link rate");
    }
    crate::println!("xegfx: lower screen: shares PLL {pll} ({:x} {:x}); {t:?}", m.r(DPLL_CFG[pll as usize]), m.r(DPLL_CFG[pll as usize] + 4));
    // The port: its clock, power, and the way from the transcoder.
    rmw(&m, PORT_CLOCKS, 3 << 2, pll << 2);
    rmw(&m, PORT_CLOCKS, 1 << 11, 0);
    rmw(&m, IO_POWER, 0, 2 << 2);
    if !wait(|| m.r(IO_POWER) & 1 << 2 != 0, 2) {
        return Err("no power for its port");
    }
    m.w(TRANS_CLK_SEL, 2 << 28);
    let func = 2 << 27 | 2 << 24 | (t.vplus as u32) << 17 | (t.hplus as u32) << 16 | (lanes - 1) << 1;
    m.w(TRANS_DDI, func);
    rmw(&m, PHY + 0x28, 0xf << 4, match lanes { 1 => 0xe << 4, 2 => 0xc << 4, _ => 0 });
    train(&m, lanes, rate, caps[2] & 0x40 != 0).map_err(|_| "its link does not train")?;

    // The transcoder's timings and the link's ratios.
    let blank = |x: &[u32; 4]| (x[3] - 1) << 16 | (x[0] - 1);
    let sync = |x: &[u32; 4]| (x[2] - 1) << 16 | (x[1] - 1);
    for (r, v) in [(0x6_1000, blank(&t.h)), (0x6_1004, blank(&t.h)), (0x6_1008, sync(&t.h)), (0x6_100c, blank(&t.v)), (0x6_1010, blank(&t.v)), (0x6_1014, sync(&t.v)), (0x6_1028, 0), (0x6_101c, (t.h[0] - 1) << 16 | (t.v[0] - 1))] {
        m.w(r, v);
    }
    let data = (t.khz as u64 * 24 * 0x80_0000 / (link_khz * lanes as u64 * 8)) as u32;
    m.w(0x6_1030, 63 << 25 | data);
    m.w(0x6_1034, 0x80_0000);
    m.w(0x6_1040, (t.khz as u64 * 0x8_0000 / link_khz) as u32);
    m.w(0x6_1044, 0x8_0000);
    // As pipe A: 8 bits a channel, no dithering, no scaling.
    m.w(0x7_1030, m.r(0x7_0030));
    m.w(0x7_102c, m.r(0x7_002c));
    m.w(TRANS_MSA, m.r(0x6_0410));
    m.w(LINETIME, (8000 * t.h[3]).div_ceil(t.khz));
    for r in (0x7_1140..0x7_1160).step_by(4).chain([0x7_1168, 0x7_117c]).chain((0x7_1240..0x7_1260).step_by(4)).chain([0x7_1268]) {
        m.w(r, 0);
    }
    // All of the display buffer's other half; one watermark level of two
    // lines, and the upper plane's for when memory changes its speed.
    m.w(0x7_1240, ON | 2 << 14 | (2 * (t.h[0] * 4).div_ceil(512) + 4));
    m.w(0x7_1258, m.r(0x7_0258));
    m.w(0x7_127c, 0x7ff << 16);
    m.w(TRANS_DDI, ON | func);
    m.w(TRANSCONF, ON);
    if !wait(|| m.r(TRANSCONF) & 1 << 30 != 0, 100) {
        return Err("its pipe does not start");
    }
    kms::cursor_share(&m, 1, 0, &mut None);
    // (These wait for the plane's surface, which `kms` writes.)
    for (r, v) in [(0x7_1198, 0), (0x7_11a0, 0), (0x7_11c0, 0), (0x7_11cc, m.r(0x7_01cc)), (0x7_1180, m.r(0x7_0180))] {
        m.w(r, v);
    }
    kms::wait_frames(&m, 1, 2);
    kms::underruns(&m, 1);
    Ok(())
}

/// Everything off again, in the opposite order.
fn dark(m: &Mmio) {
    m.w(0x7_1080, 0);
    m.w(0x7_1084, 0);
    m.w(0x7_1180, 8);
    m.w(0x7_119c, 0);
    if m.r(TRANSCONF) & ON != 0 {
        kms::wait_frames(m, 1, 2);
        m.w(TRANSCONF, 0);
        wait(|| m.r(TRANSCONF) & 1 << 30 == 0, 100);
    }
    m.w(TRANS_DDI, 0);
    rmw(m, DDI_BUF, ON, 0);
    rmw(m, DP_TP, ON, 0);
    wait(|| m.r(DDI_BUF) & 1 << 7 != 0, 2);
    m.w(TRANS_CLK_SEL, 0);
    for r in (0x7_1240..0x7_1260).step_by(4).chain((0x7_1140..0x7_1160).step_by(4)).chain([0x7_127c, 0x7_117c, 0x6_8980, 0x6_8970, 0x6_8974]) {
        m.w(r, 0);
    }
    rmw(m, IO_POWER, 2 << 2, 0);
    rmw(m, PORT_CLOCKS, 0, 1 << 11);
}

/// The driver goes.
pub fn exit() {
    off();
    // (With its power, as it was found: the next driver looks for it.)
    if LOWER.lock().is_some() {
        rs2_ddk::acpi::second_screen(true);
    }
    if let Some(l) = LOWER.lock().take().filter(|l| l.aux_was_off) {
        dp::aux_power(&l.m, PORT, false);
    }
}

/// The self-test, with the lower screen on: the link, the frames and the
/// checksums at both ends. `draw`: false for black, true for a picture.
pub fn test(draw: &mut dyn FnMut(bool), say: &mut dyn FnMut(bool, core::fmt::Arguments)) {
    let Some((m, t)) = LOWER.lock().as_ref().filter(|l| l.on).map(|l| (l.m, l.t)) else { return };
    let sink = |on: u8| -> Option<Vec<u8>> {
        dp::write(&m, PORT, 0x270, &[on]).ok()?;
        let mut v = Vec::new();
        for _ in 0..20 {
            kms::wait_frames(&m, 1, 2);
            v = dp::read(&m, PORT, 0x240, 7).ok()?;
            if on == 0 || v[6] & 0xf > 1 {
                break;
            }
        }
        v.truncate(6);
        Some(v)
    };
    draw(false);
    let black = [kms::checksum(&m, 1), kms::checksum(&m, 1)];
    let (sink0, _) = (sink(1), sink(0));
    draw(true);
    let bars = kms::checksum(&m, 1);
    let (sink1, _) = (sink(1), sink(0));
    let (f0, t0) = (m.r(kms::FRAMES + B), os::uptime_ms());
    os::sleep_ms(500);
    let (frames, ms) = (m.r(kms::FRAMES + B).wrapping_sub(f0) as u64, os::uptime_ms() - t0);
    let (_, ok, s) = link(&m, 4, 7).unwrap_or_default();
    let under = (kms::underruns(&m, 0), kms::underruns(&m, 1));
    let errors = dp::read(&m, PORT, 0x210, 8);
    let want = t.khz as u64 * 1000 / (t.h[3] * t.v[3]) as u64;
    say(ok && (frames * 1000 / ms).abs_diff(want) <= 3, format_args!("the lower screen: {} frames a second, its link {s:x?}, errors {errors:x?}", frames * 1000 / ms));
    say(black[0] == black[1] && bars != black[0] && sink1 != sink0 && under == (0, 0), format_args!("its picture: black {black:x?}, bars {bars:#x}; in the panel {sink0:x?}, {sink1:x?}; underruns {under:x?}"));
}

/// The link as the panel sees it: lanes, alignment, sink.
pub fn state() -> Option<Vec<u8>> {
    let m = LOWER.lock().as_ref().map(|l| l.m)?;
    dp::read(&m, PORT, 0x200, 6).ok()
}
