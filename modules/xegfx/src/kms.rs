//! The display engine: pipe A, its panel and plane 1 taken over from the
//! firmware: page flips and a hardware cursor.
//!
//! The panel keeps the firmware's timings, link and framebuffer (stolen
//! memory, behind the aperture). What is changed is written so that the
//! plane's surface register comes last: it arms the plane's other
//! registers and its share of the display buffer, all taken at the next
//! vertical blank.
//!
//! Display registers need no forcewake. The display engine does not look
//! in the processors' caches: what it shows has to be in memory.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use rs2_ddk::sync::SpinLock;
use rs2_ddk::Framebuffer;

use crate::{os, with, Buffer, Mmio};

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

struct Cursor {
    buf: Buffer,
    /// CUR_CTL for the image's size (0: none defined).
    mode: u32,
    hot: (u32, u32),
    ctl: u32,
    pos: u32,
}

pub struct Kms {
    m: Mmio,
    mode: (u32, u32),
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
    let mut k = Kms { m, mode, fb_base: fb.base, surf: m.r(PLANE_SURF) & !0xfff, fb_bytes: bytes, stride, format: fb.format, cursor: None, share: None, flip: None };
    if let Some(buf) = with(|g| g.alloc(CURSOR_PAGES)).flatten() {
        if k.cursor_share() {
            k.cursor = Some(Cursor { buf, mode: 0, hot: (0, 0), ctl: 0, pos: 0 });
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
    k.unflip();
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

impl Kms {
    /// A share of the display buffer for the cursor, from the end of plane
    /// 1's, and watermarks: where the plane has a level, its lines at two
    /// blocks each (a 256-pixel ARGB row), plus one.
    fn cursor_share(&mut self) -> bool {
        let m = self.m;
        let old = m.r(PLANE_BUF_CFG);
        let (first, last) = (old & 0xfff, old >> 16 & 0xfff);
        let pairs = (0..WM_LEVELS).map(|l| (PLANE_WM + 4 * l, CUR_WM + 4 * l)).chain([(PLANE_WM_SAGV, CUR_WM_SAGV)]);
        let wms: Vec<(u32, u32)> = pairs.map(|(p, c)| (m.r(p), c)).collect();
        let left = (last + 1).saturating_sub(first + CURSOR_SHARE);
        if m.r(CUR_BUF_CFG) != 0 || wms[0].0 & ON == 0 || wms.iter().any(|w| w.0 & ON != 0 && w.0 & WM_BLOCKS > left) {
            crate::println!("xegfx: display: no room for a cursor in the display buffer ({old:#x}, cursor {:#x}, watermarks {wms:x?})", m.r(CUR_BUF_CFG));
            return false;
        }
        for (wm, r) in wms {
            let lines = ((wm & WM_LINES) >> 14).max(1);
            let blocks = (lines + 1) * 2 + 1;
            m.w(r, if wm & ON != 0 && blocks <= CURSOR_SHARE { ON | lines << 14 | blocks } else { 0 });
        }
        m.w(CUR_WM_TRANS, 0);
        m.w(CUR_WM_SAGV_TRANS, 0);
        m.w(PLANE_BUF_CFG, (last - CURSOR_SHARE) << 16 | first);
        m.w(CUR_BUF_CFG, last << 16 | (last + 1 - CURSOR_SHARE));
        m.w(CUR_CTL, 0);
        m.w(CUR_BASE, 0);
        m.w(PLANE_SURF, self.surf);
        self.share = Some(old);
        true
    }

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
        c.hot = (hx, hy);
        c.ctl = !0;
        true
    }

    fn move_cursor(&mut self, x: u32, y: u32, visible: bool) {
        let m = self.m;
        let Some(c) = self.cursor.as_mut() else { return };
        let ctl = if visible { c.mode } else { 0 };
        let coord = |v: u32, hot: u32| {
            let p = v as i32 - hot as i32;
            if p < 0 { 1 << 15 | (-p as u32 & 0x7fff) } else { p as u32 & 0x7fff }
        };
        let pos = coord(y, c.hot.1) << 16 | coord(x, c.hot.0);
        if ctl == c.ctl && (ctl == 0 || pos == c.pos) {
            return;
        }
        m.w(CUR_CTL, ctl);
        m.w(CUR_POS, pos);
        m.w(CUR_BASE, if ctl != 0 { c.buf.gtt } else { 0 });
        (c.ctl, c.pos) = (ctl, pos);
    }

    fn unflip(&mut self) -> bool {
        if self.flip.take().is_none() {
            return false;
        }
        self.m.w(PLANE_STRIDE, self.stride / 64);
        self.m.w(PLANE_SURF, self.surf);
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

/// Show a frame of the mode's size, linear XRGB, `stride` bytes a row, at
/// global GTT address `gtt`. A flip waits for the one before it to be on
/// the screen, so there is at most one a refresh.
pub fn flip(gtt: u32, stride: u32, w: u32, h: u32) -> bool {
    let fits = |k: &Kms| k.mode == (w, h) && stride % 64 == 0 && stride >= w * 4 && gtt % crate::SCAN_ALIGN == 0;
    let Some((m, prev)) = KMS.lock().as_ref().filter(|k| fits(k)).map(|k| (k.m, k.flip)) else { return false };
    if let Some(p) = prev {
        poll(|| m.r(PLANE_SURFLIVE) & !0xfff == p, 50);
    }
    let mut g = KMS.lock();
    let Some(k) = g.as_mut().filter(|k| fits(k)) else { return false };
    m.w(PLANE_STRIDE, stride / 64);
    m.w(PLANE_SURF, gtt);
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
    poll(|| !inside(m.r(PLANE_SURFLIVE) & !0xfff), 100);
    back
}

pub fn flips() -> u64 {
    FLIPS.load(Ordering::Relaxed)
}

/// The DDK's display class.
pub struct Display;

impl rs2_ddk::display::Display for Display {
    fn modes(&self) -> Vec<(u32, u32)> {
        KMS.lock().as_ref().map_or(Vec::new(), |k| alloc::vec![k.mode])
    }

    fn set_mode(&self, width: u32, height: u32) -> Option<Framebuffer> {
        let g = KMS.lock();
        let k = g.as_ref().filter(|k| k.mode == (width, height))?;
        Some(Framebuffer { base: k.fb_base, size: k.fb_bytes, width, height, stride: k.stride / 4, format: k.format })
    }

    fn pm_area(&self) -> Option<(u64, u64)> {
        KMS.lock().as_ref().map(|k| (k.fb_base, (k.stride as u64 * k.mode.1 as u64).next_multiple_of(4096)))
    }

    fn preferred(&self) -> Option<(u32, u32)> {
        KMS.lock().as_ref().map(|k| k.mode)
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
