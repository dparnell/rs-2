//! The display engine: pipe A, its panel and plane 1 taken over from the
//! firmware: page flips, a hardware cursor, and resolutions.
//!
//! The panel keeps the firmware's timings, link and framebuffer (stolen
//! memory, behind the aperture); smaller resolutions are stretched to it by
//! the pipe's scaler. Where there is a second built-in panel below it
//! ([`crate::lower`]), each resolution has a taller one that goes on there:
//! one framebuffer, whose first rows pipe A shows and the rest pipe B.
//!
//! What is changed is written so that the plane's surface register comes
//! last: it arms the plane's other registers and its share of the display
//! buffer, all taken at the next vertical blank.
//!
//! Display registers need no forcewake. The display engine does not look
//! in the processors' caches: what it shows has to be in memory.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use rs2_ddk::sync::SpinLock;
use rs2_ddk::Framebuffer;

use crate::{lower, os, with, Buffer, Mmio};

// Pipe A's registers; the other pipes' are 0x1000 apart.
pub const HTOTAL: u32 = 0x6_0000;
pub const VTOTAL: u32 = 0x6_000c;
pub const PIPESRC: u32 = 0x6_001c;
const CRC_CTL: u32 = 0x6_0050;
const CRC_RESULT: u32 = 0x6_0064;
const TRANSCONF: u32 = 0x7_0008;
pub const FRAMES: u32 = 0x7_0040;
const STATUS: u32 = 0x7_0058;
const CUR_CTL: u32 = 0x7_0080;
const CUR_BASE: u32 = 0x7_0084;
const CUR_POS: u32 = 0x7_0088;
const CUR_WM: u32 = 0x7_0140;
const CUR_WM_SAGV: u32 = 0x7_0158;
const CUR_WM_SAGV_TRANS: u32 = 0x7_015c;
const CUR_WM_TRANS: u32 = 0x7_0168;
const CUR_BUF_CFG: u32 = 0x7_017c;
const PLANE_CTL: u32 = 0x7_0180;
const PLANE_STRIDE: u32 = 0x7_0188;
const PLANE_POS: u32 = 0x7_018c;
const PLANE_SIZE: u32 = 0x7_0190;
const PLANE_OFFSET: u32 = 0x7_01a4;
/// The scaler: control, window's position and size (which arms it), phases.
const PS_POS: u32 = 0x6_8170;
const PS_SIZE: u32 = 0x6_8174;
const PS_CTL: u32 = 0x6_8180;
const PS_VPHASE: u32 = 0x6_8188;
const PS_HPHASE: u32 = 0x6_8194;
const PLANE_SURF: u32 = 0x7_019c;
const PLANE_SURFLIVE: u32 = 0x7_01ac;
const PLANE_WM: u32 = 0x7_0240;
const PLANE_WM_SAGV: u32 = 0x7_0258;
const PLANE_BUF_CFG: u32 = 0x7_027c;

const ON: u32 = 1 << 31;
const PLANE_FORMAT_AND_TILING: u32 = 0x1f << 23 | 7 << 10;
const PLANE_XRGB8888_LINEAR: u32 = 4 << 24;
/// Underruns: seen, and its soft, hard and port kinds. Written back to
/// clear.
const UNDERRUNS: u32 = 1 << 31 | 7 << 26;
const WM_LEVELS: u32 = 6;
const WM_LINES: u32 = 0x1fff << 14;
const WM_BLOCKS: u32 = 0xfff;
const CURSOR_SHARE: u32 = 32;
const CURSOR_ARB_SLOTS: u32 = 1 << 28;
pub const CURSOR_PAGES: usize = 64;
/// From pipe A's registers to pipe B's (the scaler's: 0x800).
const PIPE: u32 = 0x1000;
/// Resolutions besides the panel's own.
const SIZES: [(u32, u32); 7] = [(800, 600), (1024, 768), (1280, 800), (1440, 900), (1680, 1050), (1920, 1200), (2240, 1400)];

/// The row the pipe is at.
const SCANLINE: u32 = 0x7_0000;

/// A cursor's three registers are taken over together when a frame ends:
/// not while they are being written (as i915 does; no difference measured).
fn evade(m: &Mmio, at: u32) {
    let rows = m.r(VTOTAL + at) & 0x1fff;
    crate::wait(|| {
        let row = m.r(SCANLINE + at) & 0xf_ffff;
        row + 8 < rows || row > rows + 2
    }, 1);
}

struct Cursor {
    /// Its square: 64, 128 or 256 pixels.
    side: i32,
    buf: Buffer,
    /// CUR_CTL for the image's size (0: none defined).
    mode: u32,
    hot: (u32, u32),
    /// What each pipe was last given: CUR_CTL and CUR_POS.
    now: [(u32, u32); 2],
}

pub struct Kms {
    m: Mmio,
    panel: (u32, u32),
    /// The second panel, if there is one below.
    below: Option<(u32, u32)>,
    /// The desktop, and how many of its rows are pipe A's.
    mode: (u32, u32),
    rows: u32,
    /// The firmware's framebuffer: processor's and GTT address, size.
    fb_base: u64,
    surf: u32,
    fb_bytes: u64,
    stride: u32,
    format: u32,
    cursor: Option<Cursor>,
    /// Plane 1's share of the display buffer as the firmware had it, if the
    /// cursor took a part.
    share: Option<u32>,
    first_stride: u32,
    /// The frame armed in place of the framebuffer.
    flip: Option<u32>,
}

static KMS: SpinLock<Option<Kms>> = SpinLock::new(None);
static FLIPS: AtomicU64 = AtomicU64::new(0);

/// Take pipe A over: `fb` is the loader's framebuffer, `bytes` what the
/// firmware's GTT entries cover from the plane's surface on.
pub fn init(m: Mmio, fb: &Framebuffer, bytes: u64) -> bool {
    let ctl = m.r(PLANE_CTL);
    let src = m.r(PIPESRC);
    let mode = ((src >> 16) + 1, (src & 0xffff) + 1);
    let active = ((m.r(HTOTAL) & 0xffff) + 1, (m.r(VTOTAL) & 0xffff) + 1);
    let stride = (m.r(PLANE_STRIDE) & 0x7ff) * 64;
    let fits = m.r(TRANSCONF) & ON != 0
        && ctl & ON != 0
        && ctl & PLANE_FORMAT_AND_TILING == PLANE_XRGB8888_LINEAR
        && mode == (fb.width, fb.height)
        && mode == active
        && stride == fb.stride * 4
        && stride as u64 * mode.1 as u64 <= bytes;
    if !fits {
        crate::println!("xegfx: display: plane control {ctl:#x}, {mode:?} on {active:?}: not the loader's framebuffer; left to the firmware");
        return false;
    }
    m.w(STATUS, UNDERRUNS);
    // The one below is as wide, or it is left dark.
    let below = lower::find(m).filter(|b| b.0 == mode.0);
    let mut k = Kms { m, panel: mode, below, mode, rows: mode.1, first_stride: stride, fb_base: fb.base, surf: m.r(PLANE_SURF) & !0xfff, fb_bytes: bytes, stride, format: fb.format, cursor: None, share: None, flip: None };
    if let Some(buf) = with(|g| g.alloc(CURSOR_PAGES)).flatten() {
        if cursor_share(&m, 0, k.surf, &mut k.share) {
            k.cursor = Some(Cursor { side: 64, buf, mode: 0, hot: (0, 0), now: [(0, 0); 2] });
        } else {
            with(|g| g.release(buf));
        }
    }
    crate::println!(
        "xegfx: display: {}x{} taken over, {} KB of framebuffer{}",
        mode.0,
        mode.1,
        bytes / 1024,
        if k.cursor.is_some() { ", hardware cursor" } else { "" }
    );
    *KMS.lock() = Some(k);
    true
}

/// The firmware's picture back, before the driver goes.
pub fn exit() {
    let Some(mut k) = KMS.lock().take() else { return };
    let m = k.m;
    k.flip = None;
    lower::off();
    k.scan(k.panel, k.panel.1, k.first_stride);
    m.w(CUR_CTL, 0);
    m.w(CUR_BASE, 0);
    if let Some(share) = k.share {
        for r in cursor_wms() {
            m.w(r, 0);
        }
        m.w(CUR_BUF_CFG, 0);
        m.w(PLANE_BUF_CFG, share);
    }
    m.w(PLANE_SURF, k.surf);
    // Until the display no longer reads from the driver's memory.
    wait_frames(&m, 0, 2);
    if let Some(c) = k.cursor.take() {
        with(|g| g.release(c.buf));
    }
}

pub fn present() -> bool {
    KMS.lock().is_some()
}

fn cursor_wms() -> impl Iterator<Item = u32> {
    (0..WM_LEVELS).map(|l| CUR_WM + 4 * l).chain([CUR_WM_SAGV, CUR_WM_SAGV_TRANS, CUR_WM_TRANS])
}

/// Wait until the pipe has begun `n` more frames.
pub fn wait_frames(m: &Mmio, pipe: u32, n: u32) -> bool {
    let at = FRAMES + pipe * 0x1000;
    let f = m.r(at);
    crate::wait(|| m.r(at).wrapping_sub(f) >= n, 50 * n as u64)
}

/// Underruns since the last call (a pipe's status bits).
pub fn underruns(m: &Mmio, pipe: u32) -> u32 {
    let r = STATUS + pipe * 0x1000;
    let v = m.r(r) & UNDERRUNS;
    m.w(r, v);
    v
}

/// The checksum of what the pipe sends to its panel, of one whole frame.
pub fn checksum(m: &Mmio, pipe: u32) -> u32 {
    let p = pipe * 0x1000;
    // Enabled, and the pipe's output behind the planes' blending.
    m.w(CRC_CTL + p, ON | 4 << 28);
    wait_frames(m, pipe, 3);
    let v = m.r(CRC_RESULT + p);
    m.w(CRC_CTL + p, 0);
    v
}

/// A share of the display buffer for a pipe's cursor, from the end of its
/// plane 1's, and watermarks: where the plane has a level, its lines at two
/// blocks each (a 256-pixel ARGB row), plus one. `share`: the plane's as it
/// was.
pub fn cursor_share(m: &Mmio, pipe: u32, surf: u32, share: &mut Option<u32>) -> bool {
    let at = pipe * PIPE;
    let old = m.r(PLANE_BUF_CFG + at);
    let (first, last) = (old & 0xfff, old >> 16 & 0xfff);
    let pairs = (0..WM_LEVELS).map(|l| (PLANE_WM + 4 * l, CUR_WM + 4 * l)).chain([(PLANE_WM_SAGV, CUR_WM_SAGV)]);
    let wms: Vec<(u32, u32)> = pairs.map(|(p, c)| (m.r(p + at), c + at)).collect();
    let left = (last + 1).saturating_sub(first + CURSOR_SHARE);
    if m.r(CUR_BUF_CFG + at) != 0 || wms[0].0 & ON == 0 || wms.iter().any(|w| w.0 & ON != 0 && w.0 & WM_BLOCKS > left) {
        crate::println!("xegfx: display: no room for a cursor in the display buffer ({old:#x}, cursor {:#x}, watermarks {wms:x?})", m.r(CUR_BUF_CFG + at));
        return false;
    }
    for (wm, r) in wms {
        let lines = ((wm & WM_LINES) >> 14).max(1);
        let blocks = (lines + 1) * 2 + 1;
        m.w(r, if wm & ON != 0 && blocks <= CURSOR_SHARE { ON | lines << 14 | blocks } else { 0 });
    }
    m.w(CUR_WM_TRANS + at, 0);
    m.w(CUR_WM_SAGV_TRANS + at, 0);
    m.w(PLANE_BUF_CFG + at, (last - CURSOR_SHARE) << 16 | first);
    m.w(CUR_BUF_CFG + at, last << 16 | (last + 1 - CURSOR_SHARE));
    m.w(CUR_CTL + at, 0);
    m.w(CUR_BASE + at, 0);
    m.w(PLANE_SURF + at, surf);
    *share = Some(old);
    true
}

/// A scaler's starting phase for `src` pixels on `dst` (i915's
/// `skl_scaler_calc_phase`).
fn phase(src: u32, dst: u32) -> u32 {
    let p = -0x8000i64 + (((src as u64) << 16) / dst as u64) as i64 / 2;
    if p < 0 { ((0x1_0000 + p) >> 2) as u32 & 0xfffe } else { (p >> 2) as u32 & 0xfffe | 1 }
}

/// Have a pipe show `w` x `h` pixels from row `y` of the picture at `surf`,
/// on its panel of `panel` pixels: as they are, or the largest centred
/// window of their shape.
fn show(m: &Mmio, pipe: u32, (w, h): (u32, u32), y: u32, panel: (u32, u32), stride: u32, surf: u32) {
    let (at, ps) = (pipe * PIPE, pipe * 0x800);
    m.w(PLANE_STRIDE + at, stride / 64);
    m.w(PLANE_POS + at, 0);
    m.w(PLANE_OFFSET + at, y << 16);
    m.w(PLANE_SIZE + at, (h - 1) << 16 | (w - 1));
    m.w(PIPESRC + at, (w - 1) << 16 | (h - 1));
    if (w, h) == panel {
        m.w(PS_CTL + ps, 0);
        m.w(PS_POS + ps, 0);
        m.w(PS_SIZE + ps, 0);
    } else {
        let wide = panel.0 * h <= panel.1 * w;
        let (ww, wh) = if wide { (panel.0, panel.0 * h / w) } else { (panel.1 * w / h, panel.1) };
        let (ww, wh) = (ww & !1, wh & !1);
        m.w(PS_CTL + ps, ON);
        m.w(PS_VPHASE + ps, phase(h, wh));
        m.w(PS_HPHASE + ps, phase(w, ww));
        m.w(PS_POS + ps, (panel.0 - ww) / 2 << 16 | (panel.1 - wh) / 2);
        m.w(PS_SIZE + ps, ww << 16 | wh);
    }
    m.w(PLANE_SURF + at, surf);
}

impl Kms {
    fn define_cursor(&mut self, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        let Some(c) = self.cursor.as_mut() else { return false };
        let (side, mode) = match w.max(h) {
            0..=64 => (64, 0x27),
            65..=128 => (128, 0x22),
            129..=256 => (256, 0x23),
            _ => return false,
        };
        if pixels.len() < (w * h) as usize {
            return false;
        }
        let mut row = alloc::vec![0u32; side as usize];
        for y in 0..side {
            row.fill(0);
            if y < h {
                row[..w as usize].copy_from_slice(&pixels[(y * w) as usize..((y + 1) * w) as usize]);
            }
            c.buf.fill((y * side) as usize, &row);
        }
        c.mode = CURSOR_ARB_SLOTS | mode;
        c.side = side as i32;
        c.hot = (hx, hy);
        c.now = [(!0, 0); 2];
        true
    }

    fn move_cursor(&mut self, x: u32, y: u32, visible: bool) {
        let m = self.m;
        let Some(c) = self.cursor.as_mut() else { return };
        for pipe in 0..lower::pipes() {
            let (first, rows) = if pipe == 0 { (0, self.rows) } else { (self.rows, self.mode.1 - self.rows) };
            let (px, py) = (x as i32 - c.hot.0 as i32, y as i32 - c.hot.1 as i32 - first as i32);
            // Only where some of it is on this screen: one that is enabled
            // and wholly outside starves the port, and the Zenbook's lower
            // panel turns itself off.
            let on = visible && py < rows as i32 && py > -c.side && px < self.mode.0 as i32 && px > -c.side;
            let ctl = if on { c.mode } else { 0 };
            let coord = |p: i32| if p < 0 { 1 << 15 | (-p as u32 & 0x7fff) } else { p as u32 & 0x7fff };
            let pos = coord(py) << 16 | coord(px);
            let now = &mut c.now[pipe as usize];
            if ctl == now.0 && (ctl == 0 || pos == now.1) {
                continue;
            }
            let at = pipe * PIPE;
            evade(&m, at);
            m.w(CUR_CTL + at, ctl);
            m.w(CUR_POS + at, pos);
            m.w(CUR_BASE + at, if ctl != 0 { c.buf.gtt } else { 0 });
            *now = (ctl, pos);
        }
    }

    /// Put `stride` and `surf` on the planes, which keep the rest.
    fn surface(&self, stride: u32, surf: u32) {
        for at in (0..lower::pipes()).map(|p| p * PIPE) {
            self.m.w(PLANE_STRIDE + at, stride / 64);
            self.m.w(PLANE_SURF + at, surf);
        }
    }

    /// The framebuffer as `mode`, `rows` of them on pipe A.
    fn scan(&mut self, mode: (u32, u32), rows: u32, stride: u32) {
        (self.mode, self.rows, self.stride, self.flip) = (mode, rows, stride, None);
        show(&self.m, 0, (mode.0, rows), 0, self.panel, stride, self.surf);
        if let Some(below) = self.below.filter(|_| mode.1 > rows && lower::pipes() == 2) {
            show(&self.m, 1, (mode.0, mode.1 - rows), rows, below, stride, self.surf);
        }
    }

    /// What can be shown, and pipe A's rows of it.
    fn modes(&self) -> Vec<(u32, u32, u32)> {
        let mut v = Vec::new();
        for (w, h) in SIZES.into_iter().filter(|s| s.0 < self.panel.0 && s.1 < self.panel.1).chain([self.panel]) {
            v.push((w, h, h));
            let more = self.below.map_or(0, |b| b.1 * w / b.0);
            if more != 0 && w * self.panel.1 == h * self.panel.0 {
                v.push((w, h + more, h));
            }
        }
        v.retain(|&(w, h, _)| (stride_of(w) as u64) * h as u64 <= self.fb_bytes);
        v
    }

    fn unflip(&mut self) -> bool {
        if self.flip.take().is_none() {
            return false;
        }
        self.surface(self.stride, self.surf);
        true
    }
}

/// The framebuffer: processor's address, width, height, bytes a row.
pub fn picture() -> Option<(u64, u32, u32, u32)> {
    KMS.lock().as_ref().map(|k| (k.fb_base, k.mode.0, k.mode.1, k.stride))
}

/// Sleep until `done`, looking each millisecond, for at most `ms`.
fn poll(mut done: impl FnMut() -> bool, ms: u64) -> bool {
    let t0 = os::uptime_ms();
    while !done() {
        if os::uptime_ms().saturating_sub(t0) >= ms {
            return false;
        }
        os::sleep_ms(1);
    }
    true
}

/// What the pipes' planes read now.
fn live(m: &Mmio) -> impl Iterator<Item = u32> + '_ {
    (0..lower::pipes()).map(|p| m.r(PLANE_SURFLIVE + p * PIPE) & !0xfff)
}

fn stride_of(w: u32) -> u32 {
    (w * 4).next_multiple_of(64)
}

/// Switch to `w` x `h`: a mode of [`Kms::modes`]. `clear`: black first, as
/// the picture's rows land elsewhere.
pub fn set_mode(w: u32, h: u32, clear: bool) -> Option<Framebuffer> {
    let plan = KMS.lock().as_ref().and_then(|k| k.modes().into_iter().find(|m| (m.0, m.1) == (w, h)).map(|f| (k.m, f.2, k.fb_base, k.fb_bytes, k.format)));
    let (m, rows, base, size, format) = plan?;
    let stride = if w == KMS.lock().as_ref()?.panel.0 { KMS.lock().as_ref()?.first_stride } else { stride_of(w) };
    if h > rows && lower::pipes() < 2 && !lower::on() {
        return None;
    }
    if clear {
        let px = os::phys::phys_to_virt(base) as *mut u64;
        (0..stride as usize * h as usize / 8).for_each(|i| unsafe { px.add(i).write_volatile(0) });
    }
    wait_frames(&m, 0, 1);
    KMS.lock().as_mut()?.scan((w, h), rows, stride);
    wait_frames(&m, 0, 2);
    if h == rows {
        lower::off();
    }
    underruns(&m, 0);
    underruns(&m, 1);
    wait_frames(&m, 0, 2);
    let under = (underruns(&m, 0), if h > rows { underruns(&m, 1) } else { 0 });
    let below = if h > rows { alloc::format!(", {} of them on the lower screen", h - rows) } else { alloc::string::String::new() };
    crate::println!("xegfx: display: {w}x{h}{below}{}", if under != (0, 0) { alloc::format!("; underruns {under:x?}") } else { alloc::string::String::new() });
    Some(Framebuffer { base, size, width: w, height: h, stride: stride / 4, format })
}

/// Show a frame of the mode's size, linear XRGB, `stride` bytes a row, at
/// global GTT address `gtt`. A flip waits for the one before it to be on
/// the screen, so there is at most one a refresh.
pub fn flip(gtt: u32, stride: u32, w: u32, h: u32) -> bool {
    let fits = |k: &Kms| k.mode == (w, h) && stride % 64 == 0 && stride >= w * 4 && gtt % crate::SCAN_ALIGN == 0;
    let Some((m, prev)) = KMS.lock().as_ref().filter(|k| fits(k)).map(|k| (k.m, k.flip)) else { return false };
    if let Some(p) = prev {
        poll(|| live(&m).all(|a| a == p), 50);
    }
    let mut g = KMS.lock();
    let Some(k) = g.as_mut().filter(|k| fits(k)) else { return false };
    k.surface(stride, gtt);
    k.flip = Some(gtt);
    FLIPS.fetch_add(1, Ordering::Relaxed);
    true
}

/// The framebuffer back after [`flip`]; true if a frame was there.
pub fn end_flip(from_tick: bool) -> bool {
    if from_tick {
        KMS.try_lock().is_some_and(|mut g| g.as_mut().is_some_and(Kms::unflip))
    } else {
        KMS.lock().as_mut().is_some_and(Kms::unflip)
    }
}

/// Wait until the display reads nothing of the `bytes` from `gtt`; true if
/// a frame of it was armed (the framebuffer is back then).
pub fn release(gtt: u32, bytes: u64) -> bool {
    let Some(m) = KMS.lock().as_ref().map(|k| k.m) else { return false };
    let inside = |a: u32| a >= gtt && (a as u64) < gtt as u64 + bytes;
    let back = KMS.lock().as_ref().is_some_and(|k| k.flip.is_some_and(inside)) && end_flip(false);
    poll(|| !live(&m).any(inside), 100);
    back
}

pub fn flips() -> u64 {
    FLIPS.load(Ordering::Relaxed)
}

/// The DDK's display class.
pub struct Display;

impl rs2_ddk::display::Display for Display {
    fn modes(&self) -> Vec<(u32, u32)> {
        KMS.lock().as_ref().map_or(Vec::new(), |k| k.modes().into_iter().map(|m| (m.0, m.1)).collect())
    }

    fn set_mode(&self, width: u32, height: u32) -> Option<Framebuffer> {
        set_mode(width, height, true)
    }

    fn pm_area(&self) -> Option<(u64, u64)> {
        let g = KMS.lock();
        let k = g.as_ref()?;
        let most = k.modes().iter().map(|m| stride_of(m.0) as u64 * m.1 as u64).max()?;
        Some((k.fb_base, most.next_multiple_of(4096).min(k.fb_bytes)))
    }

    fn preferred(&self) -> Option<(u32, u32)> {
        KMS.lock().as_ref().map(|k| k.panel)
    }

    fn main_rows(&self) -> Option<u32> {
        KMS.lock().as_ref().filter(|k| k.mode.1 > k.rows).map(|k| k.rows)
    }

    const CURSOR: bool = true;

    fn define_cursor(&self, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        KMS.lock().as_mut().is_some_and(|k| k.define_cursor(w, h, hx, hy, pixels))
    }

    fn move_cursor(&self, x: u32, y: u32, visible: bool) {
        if let Some(mut g) = KMS.try_lock() {
            if let Some(k) = g.as_mut() {
                k.move_cursor(x, y, visible);
            }
        }
    }
}
