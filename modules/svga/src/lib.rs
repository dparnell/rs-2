//! VMware SVGA II display adapter (PCI 15ad:0405), in VMware VMs and
//! QEMU's `vmware-svga`, as a loadable module, `SVGA.KMD`
//! (docs/MODULES.md): a display adapter of DDK 1.3's display class, and
//! with 3D the device behind the kernel's SVGA3D program interface (DDK
//! 1.7, [`svga3d`]).
//!
//! The firmware leaves the adapter in the GOP mode the loader picked, and
//! as long as nobody asks for another resolution rs2 leaves it alone.
//! With `video=WxH` on the kernel command line (when the firmware does
//! not offer that mode itself), or through a mode change, the driver takes
//! the adapter over: it programs the mode through the index/value
//! register ports (BAR 0), initialises the command FIFO (BAR 2) and moves
//! the screen to the new framebuffer layout in VRAM (BAR 1).
//!
//! Once the FIFO is enabled the host may only refresh the screen when it
//! gets UPDATE commands (QEMU does that; VMware usually traces writes to
//! the framebuffer, which SVGA_REG_TRACES asks for explicitly), so the
//! kernel's timer hands each damaged rectangle (what the text screens and
//! PM drew) to [`Display::update`] about 60 times a second, which sends
//! an UPDATE for it.
//!
//! With the cursor capabilities the mouse pointer is a hardware cursor:
//! PM's server defines it once (DEFINE_CURSOR, a 32x32 AND mask and
//! 32-bit image) and the timer tick moves it through the cursor
//! registers. The driver takes the adapter over (at the mode it has) when
//! PM starts, so that the FIFO is there for it; loaded while PM runs, it
//! does so at once (the kernel asks for PM's area again).
//!
//! Unloading stops 3D (object tables gone, command buffer context 0
//! stopped), hides the cursor and gives the adapter back to its legacy
//! mode (no FIFO), in which the device shows the framebuffer by itself.

#![no_std]

extern crate alloc;

mod svga3d;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use rs2_ddk::display::{Display, Framebuffer};
use rs2_ddk::port::{inl, outl};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{log, pci, PciMatch};

rs2_ddk::module! {
    name: "VMware SVGA II",
    pci: [PciMatch::id(0x15ad, 0x0405)],
    probe: probe,
    exit: exit,
}

const SVGA_ID_2: u32 = 0x9000_0002;

// Registers (index port: BAR 0 + 0, value port: BAR 0 + 1).
const REG_ID: u32 = 0;
const REG_ENABLE: u32 = 1;
const REG_WIDTH: u32 = 2;
const REG_HEIGHT: u32 = 3;
const REG_MAX_WIDTH: u32 = 4;
const REG_MAX_HEIGHT: u32 = 5;
const REG_BITS_PER_PIXEL: u32 = 7;
const REG_RED_MASK: u32 = 9;
const REG_BYTES_PER_LINE: u32 = 12;
const REG_FB_START: u32 = 13;
const REG_FB_OFFSET: u32 = 14;
const REG_VRAM_SIZE: u32 = 15;
const REG_FB_SIZE: u32 = 16;
const REG_CAPABILITIES: u32 = 17;
const REG_MEM_START: u32 = 18;
const REG_MEM_SIZE: u32 = 19;
const REG_CONFIG_DONE: u32 = 20;
const REG_SYNC: u32 = 21;
const REG_BUSY: u32 = 22;
const REG_GUEST_ID: u32 = 23;
const REG_CURSOR_ID: u32 = 24;
const REG_CURSOR_X: u32 = 25;
const REG_CURSOR_Y: u32 = 26;
const REG_CURSOR_ON: u32 = 27;
const REG_CONFIG_DONE_OFF: u32 = 0;
const REG_TRACES: u32 = 45;

const CAP_CURSOR: u32 = 0x0000_0020;
const CAP_CURSOR_BYPASS: u32 = 0x0000_0040;
const CAP_CURSOR_BYPASS_2: u32 = 0x0000_0080;
const CAP_EXTENDED_FIFO: u32 = 0x0000_8000;
const CAP_TRACES: u32 = 0x0020_0000;

// FIFO registers (dword indexes).
const FIFO_MIN: usize = 0;
const FIFO_MAX: usize = 1;
const FIFO_NEXT_CMD: usize = 2;
const FIFO_STOP: usize = 3;
/// Registers of the extended FIFO (SVGA_FIFO_NUM_REGS).
const FIFO_NUM_REGS: u32 = 291;

const CMD_UPDATE: u32 = 1;
const CMD_DEFINE_CURSOR: u32 = 19;
/// Cursor images are 32x32 (one mask word per row).
const CURSOR_DIM: u32 = 32;

/// Guest OS identifier for SVGA_REG_GUEST_ID: OS/2 in VMware's list.
const GUEST_OS2: u32 = 0x5009;

/// Modes offered to a display settings dialog (those that fit).
const MODES: [(u32, u32); 10] = [
    (640, 480),
    (800, 600),
    (1024, 768),
    (1152, 864),
    (1280, 800),
    (1280, 1024),
    (1400, 1050),
    (1600, 1200),
    (1920, 1080),
    (1920, 1200),
];

struct Svga {
    io: u16,
    /// VRAM: physical address and size.
    vram: u64,
    vram_size: u64,
    /// The FIFO, mapped, and its size in bytes.
    fifo: *mut u32,
    fifo_size: u32,
    caps: u32,
    max: (u32, u32),
    /// The FIFO is set up (the driver owns the adapter).
    enabled: bool,
    width: u32,
    height: u32,
    /// A cursor is defined; the position and visibility last set.
    cursor: bool,
    cursor_sent: Option<(u32, u32, bool)>,
}

unsafe impl Send for Svga {}

static SVGA: SpinLock<Option<Svga>> = SpinLock::new(None);
/// The framebuffer when the module was loaded (the firmware's mode, if the
/// adapter was in its legacy mode then): where the screens go back to
/// when it is unloaded.
static LEGACY_FB: SpinLock<Option<Framebuffer>> = SpinLock::new(None);
/// Whether [`tick`] has updates to send.
static ACTIVE: AtomicBool = AtomicBool::new(false);

impl Svga {
    fn read(&self, reg: u32) -> u32 {
        unsafe {
            outl(self.io, reg);
            inl(self.io + 1)
        }
    }

    fn write(&self, reg: u32, v: u32) {
        unsafe {
            outl(self.io, reg);
            outl(self.io + 1, v);
        }
    }

    fn fifo_get(&self, i: usize) -> u32 {
        unsafe { self.fifo.add(i).read_volatile() }
    }

    fn fifo_set(&self, i: usize, v: u32) {
        unsafe { self.fifo.add(i).write_volatile(v) }
    }

    /// Set up the command FIFO and tell the device the driver is ready.
    fn enable_fifo(&mut self) {
        // (A driver that ended may have left it on.)
        self.write(REG_CONFIG_DONE, REG_CONFIG_DONE_OFF);
        let min = if self.caps & CAP_EXTENDED_FIFO != 0 { FIFO_NUM_REGS * 4 } else { 16 };
        self.fifo_set(FIFO_MIN, min);
        self.fifo_set(FIFO_MAX, self.fifo_size);
        self.fifo_set(FIFO_NEXT_CMD, min);
        self.fifo_set(FIFO_STOP, min);
        self.write(REG_CONFIG_DONE, 1);
        if self.caps & CAP_TRACES != 0 {
            self.write(REG_TRACES, 1);
        }
        self.enabled = true;
    }

    /// Append a command to the FIFO; with `wait`, make room by letting
    /// the device catch up, otherwise give up when the FIFO is full.
    fn fifo_cmd(&self, words: &[u32], wait: bool) -> bool {
        let (min, max) = (self.fifo_get(FIFO_MIN), self.fifo_get(FIFO_MAX));
        let range = max - min;
        let need = words.len() as u32 * 4;
        let free = |s: &Self| {
            let (next, stop) = (s.fifo_get(FIFO_NEXT_CMD), s.fifo_get(FIFO_STOP));
            range - (next + range - stop) % range - 4
        };
        if free(self) < need {
            if !wait {
                return false;
            }
            self.write(REG_SYNC, 1);
            for _ in 0..1_000_000 {
                if self.read(REG_BUSY) == 0 || free(self) >= need {
                    break;
                }
            }
            if free(self) < need {
                return false;
            }
        }
        let mut next = self.fifo_get(FIFO_NEXT_CMD);
        for &w in words {
            self.fifo_set(next as usize / 4, w);
            next += 4;
            if next >= max {
                next = min;
            }
        }
        core::sync::atomic::fence(Ordering::SeqCst);
        self.fifo_set(FIFO_NEXT_CMD, next);
        true
    }

    fn update(&self, wait: bool) -> bool {
        self.update_rect(0, 0, self.width, self.height, wait)
    }

    fn update_rect(&self, x: u32, y: u32, w: u32, h: u32, wait: bool) -> bool {
        self.fifo_cmd(&[CMD_UPDATE, x, y, w, h], wait)
    }

    /// Program a mode; returns the new framebuffer.
    fn set_mode(&mut self, w: u32, h: u32) -> Option<Framebuffer> {
        if w == 0 || h == 0 || w > self.max.0 || h > self.max.1 || w as u64 * h as u64 * 4 > self.vram_size {
            return None;
        }
        self.write(REG_WIDTH, w);
        self.write(REG_HEIGHT, h);
        self.write(REG_BITS_PER_PIXEL, 32);
        self.write(REG_ENABLE, 1);
        self.write(REG_GUEST_ID, GUEST_OS2);
        if !self.enabled {
            self.enable_fifo();
        }
        let (rw, rh) = (self.read(REG_WIDTH), self.read(REG_HEIGHT));
        let pitch = self.read(REG_BYTES_PER_LINE);
        let offset = self.read(REG_FB_OFFSET) as u64;
        let fb_size = self.read(REG_FB_SIZE) as u64;
        if (rw, rh) != (w, h) || pitch < w * 4 || offset + pitch as u64 * h as u64 > self.vram_size {
            log!("svga: mode {w}x{h} refused (got {rw}x{rh}, pitch {pitch})");
            return None;
        }
        self.width = w;
        self.height = h;
        let format = if self.read(REG_RED_MASK) == 0x00ff_0000 { 1 } else { 0 };
        Some(Framebuffer {
            base: self.vram + offset,
            size: fb_size.max(pitch as u64 * h as u64),
            width: w,
            height: h,
            stride: pitch / 4,
            format,
        })
    }
}

/// Find the adapter; switch to the `video=` mode if the loader could not
/// set it through the firmware.
fn probe(dev: &pci::Device) -> bool {
    dev.enable();
    let io = dev.bar(0) as u16;
    let mut s = Svga {
        io,
        vram: 0,
        vram_size: 0,
        fifo: core::ptr::null_mut(),
        fifo_size: 0,
        caps: 0,
        max: (0, 0),
        enabled: false,
        width: 0,
        height: 0,
        cursor: false,
        cursor_sent: None,
    };
    s.write(REG_ID, SVGA_ID_2);
    if io == 0 || s.read(REG_ID) != SVGA_ID_2 {
        log!("svga: VMware SVGA II does not support version 2");
        return false;
    }
    s.vram = s.read(REG_FB_START) as u64;
    s.vram_size = s.read(REG_VRAM_SIZE) as u64;
    s.caps = s.read(REG_CAPABILITIES);
    s.max = (s.read(REG_MAX_WIDTH), s.read(REG_MAX_HEIGHT));
    let (fifo, fifo_size) = (s.read(REG_MEM_START) as u64, s.read(REG_MEM_SIZE));
    if s.vram == 0 || fifo == 0 || fifo_size < 4096 {
        log!("svga: bad VRAM/FIFO configuration");
        return false;
    }
    s.fifo = rs2_ddk::mmio_map(fifo, fifo_size as u64) as *mut u32;
    s.fifo_size = fifo_size;
    log!(
        "svga: VMware SVGA II, {} MB VRAM, up to {}x{}, capabilities {:#x}",
        s.vram_size >> 20,
        s.max.0,
        s.max.1,
        s.caps
    );
    log_3d(&s);
    let legacy = s.read(REG_CONFIG_DONE) == 0;
    *SVGA.lock() = Some(s);
    if legacy {
        *LEGACY_FB.lock() = rs2_ddk::kernel::framebuffer();
    }
    if !rs2_ddk::display::register(Adapter) {
        *SVGA.lock() = None;
        return false;
    }
    if !legacy {
        // The driver before this one ended without giving the adapter back:
        // it shows only what it is told to.
        take_over();
    }
    let want = video_mode(&rs2_ddk::kernel::cmdline());
    let cur = rs2_ddk::kernel::framebuffer().map(|f| (f.width, f.height));
    if let Some((w, h)) = want {
        if Some((w, h)) != cur && !rs2_ddk::kernel::set_display_mode(w, h) {
            log!("svga: cannot set {w}x{h}");
        }
    }
    true
}

/// `video=WIDTHxHEIGHT` on the command line (anything after the height,
/// such as `-32` or `@60`, is ignored).
fn video_mode(cmdline: &str) -> Option<(u32, u32)> {
    let v = cmdline.split_whitespace().find_map(|w| w.strip_prefix("video="))?;
    let (w, rest) = v.split_once(['x', 'X'])?;
    let h = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Unloading: 3D stops, the cursor goes, and the adapter goes back to its
/// legacy mode, in which it shows the framebuffer without UPDATE commands:
/// in the mode it had when the module was loaded (the firmware's), to
/// which the screens move back, since the legacy display shows that
/// layout (QEMU's: the VGA side's).
fn exit() {
    svga3d::shutdown();
    ACTIVE.store(false, Ordering::Relaxed);
    let legacy = *LEGACY_FB.lock();
    let mut g = SVGA.lock();
    if let Some(s) = g.as_mut().filter(|s| s.enabled) {
        let back = legacy.filter(|l| rs2_ddk::kernel::framebuffer().is_some_and(|f| (f.width, f.height, f.base, f.stride) != (l.width, l.height, l.base, l.stride)));
        if let Some(l) = back {
            if s.set_mode(l.width, l.height).is_none() {
                log!("svga: cannot go back to {}x{}", l.width, l.height);
            }
        }
        s.write(REG_CURSOR_ON, 0);
        s.update(true);
        s.write(REG_SYNC, 1);
        for _ in 0..1_000_000 {
            if s.read(REG_BUSY) == 0 {
                break;
            }
        }
        s.write(REG_CONFIG_DONE, REG_CONFIG_DONE_OFF);
        s.enabled = false;
        log!("svga: the adapter is back in its legacy mode");
        drop(g);
        if let Some(l) = back {
            if !rs2_ddk::kernel::display_framebuffer(&l) {
                log!("svga: the screens could not move back to {}x{}", l.width, l.height);
            }
        }
        g = SVGA.lock();
    }
    *g = None;
}

/// What the device offers for 3D (SVGA3D), logged at boot so that a run on
/// VMware tells what rs2 could use (docs/GPU.md, "VMware SVGA3D"): the
/// capability bits by name, the guest-backed object memory, and every
/// non-zero 3D device capability (SVGA_REG_DEV_CAP; svga3d_devcaps.h
/// names them).
fn log_3d(s: &Svga) {
    const REG_MAX_PRIMARY_MEM: u32 = 50;
    const REG_SUGGESTED_GBOBJECT_MEM_SIZE_KB: u32 = 51;
    const REG_DEV_CAP: u32 = 52;
    const REG_SCREENTARGET_MAX_WIDTH: u32 = 55;
    const REG_SCREENTARGET_MAX_HEIGHT: u32 = 56;
    const REG_MOB_MAX_SIZE: u32 = 57;
    const REG_CAP2: u32 = 59;
    const REG_GBOBJECT_MEM_SIZE_KB: u32 = 76;
    const REG_MEMORY_SIZE: u32 = 47;
    const CAP_3D: u32 = 0x0000_4000;
    const CAP_GBOBJECTS: u32 = 0x0800_0000;
    const CAP_CAP2_REGISTER: u32 = 0x8000_0000;
    const CAP2_GB_MEMSIZE_2: u32 = 0x0000_0008;
    const DEVCAP_MAX: u32 = 262;
    const CAPS: [(u32, &str); 16] = [
        (0x0000_4000, "3D"),
        (0x0004_0000, "IRQMASK"),
        (0x0010_0000, "GMR"),
        (0x0040_0000, "GMR2"),
        (0x0080_0000, "SCREEN_OBJECT_2"),
        (0x0100_0000, "COMMAND_BUFFERS"),
        (0x0400_0000, "CMD_BUFFERS_2"),
        (0x0800_0000, "GBOBJECTS"),
        (0x1000_0000, "DX"),
        (0x2000_0000, "HP_CMD_QUEUE"),
        (0x4000_0000, "NO_BB_RESTRICTION"),
        (0x8000_0000, "CAP2_REGISTER"),
        (0x0001_0000, "MULTIMON"),
        (0x0002_0000, "PITCHLOCK"),
        (0x0008_0000, "DISPLAY_TOPOLOGY"),
        (0x0000_8000, "EXTENDED_FIFO"),
    ];
    const CAPS2: [(u32, &str); 21] = [
        (0x0000_0001, "GROW_OTABLE"),
        (0x0000_0002, "INTRA_SURFACE_COPY"),
        (0x0000_0004, "DX2"),
        (0x0000_0008, "GB_MEMSIZE_2"),
        (0x0000_0010, "SCREENDMA_REG"),
        (0x0000_0020, "OTABLE_PTDEPTH_2"),
        (0x0000_0040, "NON_MS_TO_MS_STRETCHBLT"),
        (0x0000_0080, "CURSOR_MOB"),
        (0x0000_0100, "MSHINT"),
        (0x0000_0200, "CB_MAX_SIZE_4MB"),
        (0x0000_0400, "DX3"),
        (0x0000_0800, "FRAME_TYPE"),
        (0x0000_1000, "COTABLE_COPY"),
        (0x0000_2000, "TRACE_FULL_FB"),
        (0x0000_4000, "EXTRA_REGS"),
        (0x0000_8000, "LO_STAGING"),
        (0x0001_0000, "VIDEO_BLT"),
        (0x0002_0000, "MOBFMT_16K_PT64"),
        (0x0004_0000, "MOB_FENCE_WITH_FLAGS"),
        (0x0008_0000, "DIRTY_TRACKING_REG"),
        (0x0010_0000, "CURSOR_MOB_ALPHA3D"),
    ];
    let names = |v: u32, table: &[(u32, &str)]| {
        let mut out = alloc::string::String::new();
        for &(bit, name) in table {
            if v & bit != 0 {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(name);
            }
        }
        out
    };
    log!("svga: capabilities {}", names(s.caps, &CAPS));
    let cap2 = if s.caps & CAP_CAP2_REGISTER != 0 { s.read(REG_CAP2) } else { 0 };
    if cap2 != 0 {
        log!("svga: capabilities 2 ({cap2:#x}) {}", names(cap2, &CAPS2));
    }
    if s.caps & CAP_3D == 0 {
        log!("svga: no 3D (turn on 3D acceleration in the VM's display settings)");
        return;
    }
    if s.caps & CAP_GBOBJECTS == 0 {
        log!("svga: 3D without guest-backed objects (an old virtual hardware version): not usable by Mesa's svga driver");
        return;
    }
    let gb_kb = if cap2 & CAP2_GB_MEMSIZE_2 != 0 { s.read(REG_GBOBJECT_MEM_SIZE_KB) } else { s.read(REG_SUGGESTED_GBOBJECT_MEM_SIZE_KB) };
    log!(
        "svga: guest-backed memory {} MB, largest object {} MB, memory size {} MB, primary {} MB, screen targets up to {}x{}",
        gb_kb / 1024,
        s.read(REG_MOB_MAX_SIZE) >> 20,
        s.read(REG_MEMORY_SIZE) >> 20,
        s.read(REG_MAX_PRIMARY_MEM) >> 20,
        s.read(REG_SCREENTARGET_MAX_WIDTH),
        s.read(REG_SCREENTARGET_MAX_HEIGHT)
    );
    let mut line = alloc::string::String::new();
    let mut n = 0;
    for i in 0..DEVCAP_MAX {
        s.write(REG_DEV_CAP, i);
        let v = s.read(REG_DEV_CAP);
        if v == 0 {
            continue;
        }
        if !line.is_empty() {
            line.push(' ');
        }
        let _ = core::fmt::Write::write_fmt(&mut line, format_args!("{i}={v:#x}"));
        n += 1;
        if line.len() > 100 {
            log!("svga3d devcaps: {line}");
            line.clear();
        }
    }
    if !line.is_empty() {
        log!("svga3d devcaps: {line}");
    }
    log!("svga3d: {n} non-zero device capabilities of {DEVCAP_MAX}");
}

/// Write registers in order under the driver's lock (svga3d's command
/// buffer submission: COMMAND_HIGH, then COMMAND_LOW).
pub(crate) fn reg_write(regs: &[(u32, u32)]) -> bool {
    let g = SVGA.lock();
    let Some(s) = g.as_ref() else { return false };
    for &(r, v) in regs {
        s.write(r, v);
    }
    true
}

/// The adapter as the kernel sees it (the state is in [`SVGA`]).
struct Adapter;

impl Display for Adapter {
    /// Resolutions that fit the adapter (for a display settings dialog).
    fn modes(&self) -> Vec<(u32, u32)> {
        let g = SVGA.lock();
        let Some(s) = g.as_ref() else { return Vec::new() };
        MODES.iter().copied().filter(|&(w, h)| w <= s.max.0 && h <= s.max.1 && w as u64 * h as u64 * 4 <= s.vram_size).collect()
    }

    /// Switch to `w` x `h` (32 bits per pixel); the kernel moves the
    /// screens to the new framebuffer.
    fn set_mode(&self, w: u32, h: u32) -> Option<Framebuffer> {
        let mut g = SVGA.lock();
        let s = g.as_mut()?;
        let fb = s.set_mode(w, h)?;
        log!("svga: mode {w}x{h}");
        s.update(true);
        s.cursor_sent = None;
        ACTIVE.store(true, Ordering::Relaxed);
        Some(fb)
    }

    /// The memory PM maps (taking the adapter over first): VRAM from its
    /// start, as much as the largest mode needs (at most what a 3840x2160
    /// screen takes), so that a mode change under PM stays inside.
    fn pm_area(&self) -> Option<(u64, u64)> {
        take_over();
        let g = SVGA.lock();
        let s = g.as_ref().filter(|s| s.enabled)?;
        let need = (s.max.0 as u64 * s.max.1 as u64 * 4).min(PM_AREA_MAX);
        Some((s.vram, s.vram_size.min(need)))
    }

    const UPDATE: bool = true;

    /// From the timer: send an UPDATE for what changed while the driver
    /// owns the adapter (before that the device shows the framebuffer by
    /// itself). False: the FIFO is full, the rest next time.
    fn update(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        if !ACTIVE.load(Ordering::Relaxed) {
            return true;
        }
        let Some(g) = SVGA.try_lock() else { return false };
        let Some(s) = g.as_ref() else { return true };
        s.update_rect(x, y, w, h, false)
    }

    const CURSOR: bool = true;

    fn define_cursor(&self, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        define_cursor(w, h, hx, hy, pixels)
    }

    fn move_cursor(&self, x: u32, y: u32, visible: bool) {
        move_cursor(x, y, visible)
    }
}

/// PM is starting: own the adapter (at the mode it has, if the firmware
/// set it) so that the FIFO is available for a hardware cursor.
fn take_over() {
    let enabled = SVGA.lock().as_ref().map(|s| s.enabled);
    if enabled != Some(false) {
        return;
    }
    if let Some(fb) = rs2_ddk::kernel::framebuffer() {
        // The mode it has: the framebuffer stays where the screens draw.
        let mut g = SVGA.lock();
        if let Some(s) = g.as_mut() {
            match s.set_mode(fb.width, fb.height) {
                Some(n) if (n.base, n.stride) == (fb.base, fb.stride) => {}
                Some(n) => log!("svga: the framebuffer moved ({:#x}, {} a row, was {:#x}, {})", n.base, n.stride, fb.base, fb.stride),
                None => log!("svga: cannot take {}x{} over", fb.width, fb.height),
            }
            s.update(true);
            s.cursor_sent = None;
        }
        drop(g);
        ACTIVE.store(true, Ordering::Relaxed);
    }
    // The adapter is enabled with its FIFO now: bring 3D up and check it
    // (once; docs/GPU.md, "VMware SVGA3D").
    let state = SVGA.lock().as_ref().filter(|s| s.enabled).map(|s| (s.io, s.caps));
    // (There is no 3D class for a driver in a process of its own.)
    if let Some((io, caps)) = state.filter(|_| !rs2_ddk::kernel::in_process()) {
        svga3d::init(io, caps);
    }
}

/// Largest VRAM area mapped into PM processes.
const PM_AREA_MAX: u64 = 3840 * 2160 * 4;

/// Define the hardware cursor: `pixels` (0xAARRGGBB, `w` x `h`, at most
/// 32x32; alpha 0 is transparent) with the hot spot at (`hx`, `hy`).
/// False if the adapter has no cursor support.
fn define_cursor(w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
    if w > CURSOR_DIM || h > CURSOR_DIM || pixels.len() < (w * h) as usize {
        return false;
    }
    let mut g = SVGA.lock();
    let Some(s) = g.as_mut() else { return false };
    let need = CAP_CURSOR | CAP_CURSOR_BYPASS | CAP_CURSOR_BYPASS_2;
    if !s.enabled || s.caps & need != need {
        return false;
    }
    let n = CURSOR_DIM;
    let mut words = alloc::vec![CMD_DEFINE_CURSOR, 0, hx, hy, n, n, 1, 32];
    // AND mask: 1 bit per pixel, most significant bit first in each
    // byte, a 32-bit word per row; set where the cursor is transparent.
    for y in 0..n {
        let mut bytes = [0xffu8; 4];
        for x in 0..n {
            let a = if x < w && y < h { pixels[(y * w + x) as usize] >> 24 } else { 0 };
            if a >= 0x80 {
                bytes[x as usize / 8] &= !(0x80 >> (x % 8));
            }
        }
        words.push(u32::from_le_bytes(bytes));
    }
    for y in 0..n {
        for x in 0..n {
            let v = if x < w && y < h { pixels[(y * w + x) as usize] } else { 0 };
            words.push(if v >> 24 >= 0x80 { v & 0x00ff_ffff } else { 0 });
        }
    }
    if !s.fifo_cmd(&words, true) {
        return false;
    }
    s.write(REG_CURSOR_ID, 0);
    s.cursor = true;
    s.cursor_sent = None;
    log!("svga: hardware cursor {w}x{h}");
    true
}

/// Timer tick: put the cursor at (`x`, `y`) (pixels from the top left),
/// or hide it.
fn move_cursor(x: u32, y: u32, visible: bool) {
    let Some(mut g) = SVGA.try_lock() else { return };
    let Some(s) = g.as_mut() else { return };
    if !s.cursor || s.cursor_sent == Some((x, y, visible)) {
        return;
    }
    s.write(REG_CURSOR_ID, 0);
    s.write(REG_CURSOR_X, x);
    s.write(REG_CURSOR_Y, y);
    s.write(REG_CURSOR_ON, visible as u32);
    s.cursor_sent = Some((x, y, visible));
}
