//! The display engine: the firmware's pipe A, its panel and plane 1 taken
//! over at the probe, then mode changes and a hardware cursor.
//!
//! The panel keeps the timings the firmware trained its link at (on the
//! Surface Pro 4 an eDP panel, 2736x1824). Other resolutions go through
//! pipe A's scaler, as i915 does for a fixed-mode panel
//! (`skl_pfit_enable`): the pipe source and the plane take the mode's
//! size, and the scaler stretches it to the largest centred window with
//! the mode's aspect ratio, the rest black. The framebuffer stays the
//! firmware's, in stolen memory behind the aperture; every mode that fits
//! in it can be switched to.
//!
//! The cursor plane shows the mouse pointer (64, 128 or 256 pixels
//! square, ARGB) from a buffer in the driver's GTT window. Its share of
//! the display buffer is the firmware's if it gave one, else 32 blocks
//! from the end of plane 1's; its watermarks follow plane 1's line counts
//! at one block per line (`skl_compute_plane_wm`'s method 2 for a linear
//! plane narrower than 512 bytes a line, plus one), up to the levels its
//! share holds.
//!
//! Display registers need no forcewake. Changes are written right after
//! the frame counter moves (the start of vertical blank), the plane's
//! surface register last: it arms the plane, the watermarks and the
//! buffer allocation together. `igfxnokms` leaves the display to the
//! firmware.

use super::{Buffer, Mmio};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::Framebuffer;

const TRANSCONF_A: u32 = 0x7_0008;
const TRANSCONF_EDP: u32 = 0x7_f008;
const PIPESRC_A: u32 = 0x6_001c;
const HTOTAL_A: u32 = 0x6_0000;
const VTOTAL_A: u32 = 0x6_000c;
const HTOTAL_EDP: u32 = 0x6_f000;
const VTOTAL_EDP: u32 = 0x6_f00c;
const TRANS_DDI_FUNC_CTL_EDP: u32 = 0x6_f400;
const PIPE_FRMCOUNT_A: u32 = 0x7_0040;

const PLANE_CTL_1_A: u32 = 0x7_0180;
const PLANE_STRIDE_1_A: u32 = 0x7_0188;
const PLANE_POS_1_A: u32 = 0x7_018c;
const PLANE_SIZE_1_A: u32 = 0x7_0190;
const PLANE_SURF_1_A: u32 = 0x7_019c;
const PLANE_OFFSET_1_A: u32 = 0x7_01a4;
const PLANE_SURFLIVE_1_A: u32 = 0x7_01ac;
const PLANE_WM_1_A_0: u32 = 0x7_0240;
const PLANE_BUF_CFG_1_A: u32 = 0x7_027c;
const PLANE_CTL_ENABLE: u32 = 1 << 31;
const PLANE_CTL_FORMAT_MASK: u32 = 0xf << 24;
const PLANE_CTL_FORMAT_XRGB_8888: u32 = 4 << 24;
const PLANE_CTL_TILED_MASK: u32 = 7 << 10;

/// Pipe A's two scalers (the second at +0x100).
const PS_CTRL_1A: u32 = 0x6_8180;
const PS_WIN_POS_1A: u32 = 0x6_8170;
const PS_WIN_SZ_1A: u32 = 0x6_8174;
const PS_VPHASE_1A: u32 = 0x6_8188;
const PS_HPHASE_1A: u32 = 0x6_8194;
const PS_SCALER_EN: u32 = 1 << 31;
const SKL_PS_SCALER_MODE_HQ: u32 = 1 << 28;
const PS_PHASE_MASK: u32 = 0x7fff << 1;
const PS_PHASE_TRIP: u32 = 1;

const CUR_CTL_A: u32 = 0x7_0080;
const CUR_BASE_A: u32 = 0x7_0084;
const CUR_POS_A: u32 = 0x7_0088;
const CUR_WM_A_0: u32 = 0x7_0140;
const CUR_WM_TRANS_A: u32 = 0x7_0168;
const CUR_BUF_CFG_A: u32 = 0x7_017c;
const WM_EN: u32 = 1 << 31;
const WM_LINES_SHIFT: u32 = 14;
const WM_LINES_MASK: u32 = 0x1fff;
const WM_BLOCKS_MASK: u32 = 0xfff;
const WM_LEVELS: u32 = 8;
const CURSOR_SHARE: u32 = 32;
/// The largest cursor (256x256 ARGB).
const CURSOR_MAX: u32 = 256;

/// Pipe A's display interrupt mask and identity bits (IER stays 0: the
/// identity register latches an underrun without raising an interrupt).
const DE_PIPE_IMR_A: u32 = 0x4_4404;
const DE_PIPE_IIR_A: u32 = 0x4_4408;
const PIPE_FIFO_UNDERRUN: u32 = 1 << 31;

/// Resolutions offered besides the panel's own (those that fit in it).
const MODES: [(u32, u32); 18] = [
    (640, 480),
    (800, 600),
    (1024, 768),
    (1152, 864),
    (1280, 720),
    (1280, 800),
    (1280, 1024),
    (1368, 912),
    (1440, 900),
    (1440, 960),
    (1600, 900),
    (1600, 1200),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (1920, 1280),
    (2160, 1440),
    (2560, 1440),
];

struct Cursor {
    buf: Buffer,
    /// CUR_CTL mode for the image's size (0: none defined), and its side.
    mode: u32,
    side: u32,
    hot: (u32, u32),
    /// What the registers hold: CUR_CTL and CUR_POS.
    ctl: u32,
    pos: u32,
}

struct Kms {
    m: Mmio,
    panel: (u32, u32),
    mode: (u32, u32),
    /// The firmware's framebuffer: CPU (aperture) address, GTT address
    /// and the bytes its GTT entries cover.
    fb_base: u64,
    surf: u32,
    fb_bytes: u64,
    format: u32,
    cursor: Option<Cursor>,
    underruns: u32,
    /// A buffer object's frame armed on plane 1 in place of the
    /// framebuffer (its global GTT address), by [`flip`].
    flip: Option<u32>,
}

static KMS: SpinLock<Option<Kms>> = SpinLock::new(None);

fn cmdline_has(word: &str) -> bool {
    crate::os::cmdline_has(word)
}

fn active_size(total: u32) -> u32 {
    (total & 0x1fff) + 1
}

/// Wait for the frame counter to move: the start of a vertical blank.
fn wait_vblank(m: &Mmio) -> bool {
    let f = m.r(PIPE_FRMCOUNT_A);
    super::wait(|| m.r(PIPE_FRMCOUNT_A) != f, 100)
}

/// Take pipe A over from the firmware: `fb` is the loader's framebuffer,
/// `fb_bytes` what the firmware's GTT entries cover from the plane's
/// surface on. `cursor` is a buffer in the GTT window for the cursor
/// image (none: no hardware cursor).
pub fn init(m: Mmio, fb: &Framebuffer, fb_bytes: u64, cursor: Option<Buffer>) {
    if cmdline_has("igfxnokms") {
        crate::println!("igfx: display left to the firmware (igfxnokms)");
        return;
    }
    let ctl = m.r(PLANE_CTL_1_A);
    let edp = m.r(TRANS_DDI_FUNC_CTL_EDP);
    let edp_a = edp & 1 << 31 != 0 && matches!(edp >> 12 & 7, 0 | 4);
    let pipe_on = m.r(if edp_a { TRANSCONF_EDP } else { TRANSCONF_A }) & 1 << 31 != 0;
    if !pipe_on || ctl & PLANE_CTL_ENABLE == 0 || ctl & PLANE_CTL_TILED_MASK != 0 || ctl & PLANE_CTL_FORMAT_MASK != PLANE_CTL_FORMAT_XRGB_8888 {
        crate::println!("igfx: display: pipe A {} (eDP ddi {edp:#x}), plane ctl {ctl:#x}: not a linear XRGB plane on a running pipe; left to the firmware", if pipe_on { "on" } else { "off" });
        return;
    }
    let (ht, vt) = if edp_a { (m.r(HTOTAL_EDP), m.r(VTOTAL_EDP)) } else { (m.r(HTOTAL_A), m.r(VTOTAL_A)) };
    let panel = (active_size(ht), active_size(vt));
    let src = m.r(PIPESRC_A);
    let mode = ((src >> 16) + 1, (src & 0xffff) + 1);
    let scalers = [m.r(PS_CTRL_1A), m.r(PS_CTRL_1A + 0x100)];
    let (cur_ddb, plane_ddb) = (m.r(CUR_BUF_CFG_A), m.r(PLANE_BUF_CFG_1_A));
    let plane_wm: [u32; 8] = core::array::from_fn(|l| m.r(PLANE_WM_1_A_0 + 4 * l as u32));
    crate::println!(
        "igfx: display: {} transcoder, panel {}x{} (htotal {ht:#x} vtotal {vt:#x}), pipe source {}x{}, scalers {:#x} {:#x}",
        if edp_a { "eDP" } else { "pipe A" },
        panel.0,
        panel.1,
        mode.0,
        mode.1,
        scalers[0],
        scalers[1]
    );
    crate::println!(
        "igfx: display: plane 1 buffer {plane_ddb:#x}, watermarks {:x?}; cursor buffer {cur_ddb:#x}, ctl {:#x}",
        plane_wm,
        m.r(CUR_CTL_A)
    );
    if mode != (fb.width, fb.height) || panel.0 < mode.0 || panel.1 < mode.1 {
        crate::println!("igfx: display: the plane is not the loader's framebuffer; left to the firmware");
        return;
    }
    m.w(DE_PIPE_IIR_A, PIPE_FIFO_UNDERRUN);
    m.w(DE_PIPE_IMR_A, m.r(DE_PIPE_IMR_A) & !PIPE_FIFO_UNDERRUN);
    let mut k = Kms {
        m,
        panel,
        mode,
        fb_base: fb.base,
        surf: m.r(PLANE_SURF_1_A) & !0xfff,
        fb_bytes,
        format: fb.format,
        cursor: None,
        underruns: 0,
        flip: None,
    };
    if let Some(buf) = cursor {
        if cmdline_has("igfxnocursor") {
            crate::println!("igfx: display: no hardware cursor (igfxnocursor)");
        } else if k.cursor_init() {
            k.cursor = Some(Cursor { buf, mode: 0, side: 0, hot: (0, 0), ctl: 0, pos: 0 });
        }
    }
    crate::println!(
        "igfx: display taken over: {}x{} on a {}x{} panel, {} KB of framebuffer, {} modes{}",
        mode.0,
        mode.1,
        panel.0,
        panel.1,
        fb_bytes / 1024,
        k.modes().len(),
        if k.cursor.is_some() { ", hardware cursor" } else { "" }
    );
    *KMS.lock() = Some(k);
}

impl Kms {
    fn modes(&self) -> alloc::vec::Vec<(u32, u32)> {
        let mut v: alloc::vec::Vec<(u32, u32)> = MODES.iter().copied().filter(|&m| self.fits(m) && m != self.panel).collect();
        v.push(self.panel);
        v
    }

    fn stride(w: u32) -> u32 {
        (w * 4).next_multiple_of(64)
    }

    fn fits(&self, (w, h): (u32, u32)) -> bool {
        w >= 8 && h >= 8 && w <= self.panel.0 && h <= self.panel.1 && Self::stride(w) as u64 * h as u64 <= self.fb_bytes
    }

    fn underrun(&mut self) -> bool {
        let hit = self.m.r(DE_PIPE_IIR_A) & PIPE_FIFO_UNDERRUN != 0;
        if hit {
            self.m.w(DE_PIPE_IIR_A, PIPE_FIFO_UNDERRUN);
            self.underruns += 1;
        }
        hit
    }

    /// The scaler window for a `w` x `h` source on the panel: the largest
    /// centred one with the source's aspect ratio.
    fn window(&self, (w, h): (u32, u32)) -> (u32, u32, u32, u32) {
        let (pw, ph) = self.panel;
        let (ww, wh) = if pw as u64 * h as u64 <= ph as u64 * w as u64 {
            (pw, ((pw as u64 * h as u64 / w as u64) as u32).min(ph))
        } else {
            (((ph as u64 * w as u64 / h as u64) as u32).min(pw), ph)
        };
        let (ww, wh) = (ww & !1, wh & !1);
        ((pw - ww) / 2, (ph - wh) / 2, ww, wh)
    }

    /// Give the cursor a share of the display buffer and watermarks.
    fn cursor_init(&mut self) -> bool {
        let m = self.m;
        let ddb = |r: u32| (r & 0x3ff, r >> 16 & 0x3ff);
        let (mut cs, mut ce) = ddb(m.r(CUR_BUF_CFG_A));
        let (ps, pe) = ddb(m.r(PLANE_BUF_CFG_1_A));
        let plane_wm: [u32; 8] = core::array::from_fn(|l| m.r(PLANE_WM_1_A_0 + 4 * l as u32));
        let mut new_plane_end = None;
        if ce <= cs || m.r(CUR_BUF_CFG_A) == 0 {
            if pe < ps + CURSOR_SHARE * 4 {
                crate::println!("igfx: display: no room in the display buffer for a cursor");
                return false;
            }
            cs = pe + 1 - CURSOR_SHARE;
            ce = pe;
            new_plane_end = Some(cs - 1);
        }
        let share = ce + 1 - cs;
        if let Some(e) = new_plane_end {
            // Plane 1 gives up its last blocks: levels that no longer fit go.
            let size = e + 1 - ps;
            let mut off = false;
            for l in 0..WM_LEVELS {
                let wm = plane_wm[l as usize];
                off |= wm & WM_EN != 0 && wm & WM_BLOCKS_MASK > size;
                if off {
                    if l == 0 {
                        crate::println!("igfx: display: plane 1 needs all of its buffer; no cursor");
                        return false;
                    }
                    m.w(PLANE_WM_1_A_0 + 4 * l, 0);
                }
            }
            m.w(PLANE_BUF_CFG_1_A, e << 16 | ps);
            m.w(CUR_BUF_CFG_A, ce << 16 | cs);
            m.w(PLANE_SURF_1_A, m.r(PLANE_SURF_1_A));
        }
        // Lines as plane 1's levels; a 256-pixel ARGB cursor takes two
        // blocks a line.
        let mut wms = [0u32; WM_LEVELS as usize];
        for l in 0..WM_LEVELS as usize {
            let wm = m.r(PLANE_WM_1_A_0 + 4 * l as u32);
            if wm & WM_EN == 0 {
                break;
            }
            let lines = (wm >> WM_LINES_SHIFT & WM_LINES_MASK).max(1);
            let blocks = (lines + 1) * 2 + 1;
            if blocks > share {
                break;
            }
            wms[l] = WM_EN | lines << WM_LINES_SHIFT | blocks;
        }
        if wms[0] == 0 {
            crate::println!("igfx: display: no watermark fits the cursor's {share} blocks; no cursor");
            return false;
        }
        for (l, &w) in wms.iter().enumerate() {
            m.w(CUR_WM_A_0 + 4 * l as u32, w);
        }
        m.w(CUR_WM_TRANS_A, 0);
        m.w(CUR_CTL_A, 0);
        m.w(CUR_BASE_A, 0);
        crate::println!(
            "igfx: display: cursor buffer blocks {cs}-{ce}{}, watermarks {:x?}",
            if new_plane_end.is_some() { " (taken from plane 1)" } else { "" },
            wms
        );
        true
    }

    fn define_cursor(&mut self, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        let Some(c) = self.cursor.as_mut() else { return false };
        let side = match w.max(h) {
            0..=64 => 64,
            65..=128 => 128,
            129..=CURSOR_MAX => 256,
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
        c.mode = match side {
            64 => 0x27,
            128 => 0x22,
            _ => 0x23,
        };
        c.side = side;
        c.hot = (hx, hy);
        c.ctl = !0;
        true
    }

    fn move_cursor(&mut self, x: u32, y: u32, visible: bool) {
        let m = self.m;
        let Some(c) = self.cursor.as_mut() else { return };
        let ctl = if visible && c.mode != 0 { c.mode } else { 0 };
        let coord = |v: u32, hot: u32| {
            let p = v as i32 - hot as i32;
            if p < 0 { 1 << 15 | (-p as u32 & 0x7fff) } else { p as u32 & 0x7fff }
        };
        let pos = coord(y, c.hot.1) << 16 | coord(x, c.hot.0);
        if ctl == c.ctl && (ctl == 0 || pos == c.pos) {
            return;
        }
        m.w(CUR_CTL_A, ctl);
        m.w(CUR_POS_A, pos);
        m.w(CUR_BASE_A, if ctl != 0 { c.buf.gtt } else { 0 });
        c.ctl = ctl;
        c.pos = pos;
    }
}

pub fn present() -> bool {
    KMS.lock().is_some()
}

/// Resolutions [`set_mode`] can switch to, the panel's own last.
pub fn modes() -> alloc::vec::Vec<(u32, u32)> {
    KMS.lock().as_ref().map_or_else(alloc::vec::Vec::new, |k| k.modes())
}

fn phase(src: u32, dst: u32) -> u32 {
    let scale = ((src as u64) << 16) / dst as u64;
    let p = -0x8000i64 + scale as i64 / 2;
    if p < 0 { ((0x10000 + p) >> 2) as u32 & PS_PHASE_MASK } else { ((p >> 2) as u32 & PS_PHASE_MASK) | PS_PHASE_TRIP }
}

/// Switch to `w` x `h`; the new framebuffer, which the kernel moves the
/// screens to. The lock is held only while the registers are written (it
/// keeps interrupts off).
pub fn set_mode(w: u32, h: u32) -> Option<Framebuffer> {
    let plan = KMS.lock().as_ref().filter(|k| k.fits((w, h))).map(|k| (k.m, k.panel, k.fb_base, k.fb_bytes, k.format, k.window((w, h))));
    let (m, panel, fb_base, fb_bytes, format, win) = plan?;
    let stride = Kms::stride(w);
    let scaled = (w, h) != panel;
    // Black first: the new picture's rows land on other pixels. (The
    // kernel's physical map covers the framebuffer.)
    let px = crate::os::phys::phys_to_virt(fb_base) as *mut u64;
    let words = (fb_bytes.min(Kms::stride(panel.0) as u64 * panel.1 as u64) / 8) as usize;
    for i in 0..words {
        unsafe { px.add(i).write_volatile(0) };
    }
    wait_vblank(&m);
    {
        let mut g = KMS.lock();
        let k = g.as_mut()?;
        m.w(PLANE_CTL_1_A, m.r(PLANE_CTL_1_A));
        m.w(PLANE_STRIDE_1_A, stride / 64);
        m.w(PLANE_POS_1_A, 0);
        m.w(PLANE_OFFSET_1_A, 0);
        m.w(PLANE_SIZE_1_A, (h - 1) << 16 | (w - 1));
        m.w(PIPESRC_A, (w - 1) << 16 | (h - 1));
        if scaled {
            m.w(PS_CTRL_1A, PS_SCALER_EN | SKL_PS_SCALER_MODE_HQ);
            m.w(PS_VPHASE_1A, phase(h, win.3));
            m.w(PS_HPHASE_1A, phase(w, win.2));
            m.w(PS_WIN_POS_1A, win.0 << 16 | win.1);
            m.w(PS_WIN_SZ_1A, win.2 << 16 | win.3);
        } else {
            m.w(PS_CTRL_1A, 0);
            m.w(PS_WIN_POS_1A, 0);
            m.w(PS_WIN_SZ_1A, 0);
        }
        m.w(PLANE_SURF_1_A, k.surf);
        k.mode = (w, h);
        k.flip = None;
    }
    wait_vblank(&m);
    KMS.lock().as_mut().map(|k| k.underrun());
    for _ in 0..3 {
        wait_vblank(&m);
    }
    let under = KMS.lock().as_mut().is_some_and(|k| k.underrun());
    crate::println!(
        "igfx: display: mode {w}x{h}, stride {stride}{}; pipe source {:#x}, plane size {:#x}, scaler {:#x} at {:#x} size {:#x}{}",
        if scaled { alloc::format!(", scaled to {}x{} at {},{}", win.2, win.3, win.0, win.1) } else { alloc::string::String::new() },
        m.r(PIPESRC_A),
        m.r(PLANE_SIZE_1_A),
        m.r(PS_CTRL_1A),
        m.r(PS_WIN_POS_1A),
        m.r(PS_WIN_SZ_1A),
        if under { "; FIFO underrun" } else { "" }
    );
    Some(Framebuffer { base: fb_base, size: fb_bytes, width: w, height: h, stride: stride / 4, format })
}

/// The memory PM maps: the framebuffer, as much as the panel's mode
/// takes.
pub fn pm_area() -> Option<(u64, u64)> {
    let g = KMS.lock();
    let k = g.as_ref()?;
    let need = Kms::stride(k.panel.0) as u64 * k.panel.1 as u64;
    Some((k.fb_base, need.min(k.fb_bytes).next_multiple_of(4096)))
}

/// The panel's resolution.
pub fn preferred() -> Option<(u32, u32)> {
    KMS.lock().as_ref().map(|k| k.panel)
}

pub fn define_cursor(w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
    KMS.lock().as_mut().is_some_and(|k| k.define_cursor(w, h, hx, hy, pixels))
}

pub fn move_cursor(x: u32, y: u32, visible: bool) {
    if let Some(mut g) = KMS.try_lock() {
        if let Some(k) = g.as_mut() {
            k.move_cursor(x, y, visible);
        }
    }
}

/// FIFO underruns seen since the takeover (each mode change looks).
pub fn underruns() -> u32 {
    KMS.lock().as_mut().map_or(0, |k| {
        k.underrun();
        k.underruns
    })
}

/// `igfxmodetest`: a few seconds after the probe, switch through some
/// modes (each held 1.5 s, the console redrawn in it) and back to the
/// panel's, logging each and the underruns seen.
pub fn mode_test() {
    crate::os::sleep_ms(3000);
    let panel = preferred().unwrap_or((0, 0));
    for (w, h) in [(1368, 912), (1024, 768), (1920, 1080), (640, 480), (2160, 1440), panel] {
        let ok = rs2_ddk::kernel::set_display_mode(w, h);
        crate::println!("igfx: mode test: {w}x{h} {}", if ok { "set" } else { "refused" });
        crate::os::sleep_ms(1500);
    }
    crate::println!("igfx: mode test done: {} FIFO underrun(s)", underruns());
}

static FLIPS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Sleep until `done`, polling each millisecond, for at most `ms`.
fn poll(mut done: impl FnMut() -> bool, ms: u64) -> bool {
    let t0 = crate::os::uptime_ms();
    loop {
        if done() {
            return true;
        }
        if crate::os::uptime_ms().saturating_sub(t0) >= ms {
            return false;
        }
        crate::os::sleep_ms(1);
    }
}

/// Page flip: show a frame of `w` x `h` (the mode's size) that is
/// linear XRGB, `stride` bytes a row, at global GTT address `gtt`, in
/// place of the framebuffer. The plane takes it at the next vertical
/// blank; a flip waits for the one before it to be on the screen first,
/// so frames are shown whole, at most one a refresh. The caller holds
/// PM's lock (nothing draws on the framebuffer meanwhile) and has the
/// frame finished.
pub fn flip(gtt: u32, stride: u32, w: u32, h: u32) -> bool {
    let fits = |k: &Kms| k.mode == (w, h) && stride % 64 == 0 && stride >= w * 4 && gtt % (256 << 10) == 0;
    let Some((m, prev)) = KMS.lock().as_ref().filter(|k| fits(k)).map(|k| (k.m, k.flip)) else { return false };
    if let Some(p) = prev {
        poll(|| m.r(PLANE_SURFLIVE_1_A) & !0xfff == p, 50);
    }
    let mut g = KMS.lock();
    let Some(k) = g.as_mut().filter(|k| fits(k)) else { return false };
    m.w(PLANE_STRIDE_1_A, stride / 64);
    m.w(PLANE_SURF_1_A, gtt);
    k.flip = Some(gtt);
    FLIPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    true
}

/// The framebuffer back on the plane after [`flip`] (at the next
/// vertical blank); true if a frame was there. The caller has PM repaint.
pub fn end_flip() -> bool {
    KMS.lock().as_mut().is_some_and(Kms::unflip)
}

/// [`end_flip`] from the timer tick: nothing if the state is busy.
pub fn try_end_flip() -> bool {
    KMS.try_lock().is_some_and(|mut g| g.as_mut().is_some_and(Kms::unflip))
}

impl Kms {
    fn unflip(&mut self) -> bool {
        if self.flip.take().is_none() {
            return false;
        }
        self.m.w(PLANE_STRIDE_1_A, Kms::stride(self.mode.0) / 64);
        self.m.w(PLANE_SURF_1_A, self.surf);
        true
    }
}

/// Wait until plane 1 neither shows nor is about to show anything in
/// the `bytes` from global GTT address `gtt` (a buffer object going);
/// it is put back on the framebuffer if it was armed with it (true: the
/// caller has PM repaint).
pub fn release(gtt: u32, bytes: u64) -> bool {
    let Some(m) = KMS.lock().as_ref().map(|k| k.m) else { return false };
    let inside = |a: u32| a >= gtt && (a as u64) < gtt as u64 + bytes;
    let unflipped = KMS.lock().as_ref().is_some_and(|k| k.flip.is_some_and(inside)) && end_flip();
    poll(|| !inside(m.r(PLANE_SURFLIVE_1_A) & !0xfff), 100);
    unflipped
}

/// The display class's view.
pub struct Display;

impl rs2_ddk::display::Display for Display {
    fn modes(&self) -> alloc::vec::Vec<(u32, u32)> {
        modes()
    }

    fn set_mode(&self, width: u32, height: u32) -> Option<Framebuffer> {
        set_mode(width, height)
    }

    fn pm_area(&self) -> Option<(u64, u64)> {
        pm_area()
    }

    fn preferred(&self) -> Option<(u32, u32)> {
        preferred()
    }

    const CURSOR: bool = true;

    fn define_cursor(&self, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        define_cursor(w, h, hx, hy, pixels)
    }

    fn move_cursor(&self, x: u32, y: u32, visible: bool) {
        move_cursor(x, y, visible)
    }
}

/// Page flips so far.
pub fn flips() -> u64 {
    FLIPS.load(core::sync::atomic::Ordering::Relaxed)
}
