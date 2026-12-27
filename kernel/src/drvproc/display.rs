//! A display adapter driven by a module in a process (`ddk::display` asks
//! these). The kernel draws into the framebuffer itself, and gives PM
//! programs its memory: so what the driver says lies where must be its
//! adapter's memory, or DMA memory of its own.
//!
//! The timer tick has what changed on the screen shown and the pointer
//! moved. It cannot wait for a process, so it only notes that there is
//! something ([`Screen`]); a thread of the driver's fetches it ([`wait`]).
//!
//! A framebuffer in the driver's DMA memory (virtio-gpu's) must stay when
//! the driver ends or frees it, for the screens go on drawing into it. It is
//! kept until they draw elsewhere ([`KEPT`]). The same driver, started
//! again, gets it back when it asks for memory of that size, so nothing has
//! to move.

use super::*;

use rs2_ddk::Framebuffer;

/// For any of it: a mode change may wait for a panel or a clock.
const DISPLAY_MS: u64 = 10_000;

/// The most modes `ddk::display::modes` takes.
const MODES: usize = 64;

/// The largest pointer handed over (pixels each way).
const CURSOR_MAX: u32 = 256;

/// What a display driver is to show.
pub struct Screen {
    open: AtomicBool,
    /// Its memory is let go of: the driver has ended.
    gone: AtomicBool,
    has: AtomicU32,
    /// Something changed on the screen.
    due: AtomicBool,
    /// The pointer: x, y (24 bits each), [`VISIBLE`], [`SET`].
    cursor: AtomicU64,
    /// The driver is to be told of it (again).
    fresh: AtomicBool,
    wait: WaitQueue,
}

const VISIBLE: u64 = 1 << 48;
const SET: u64 = 1 << 49;

impl Screen {
    pub const fn new() -> Screen {
        Screen {
            open: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            has: AtomicU32::new(0),
            due: AtomicBool::new(false),
            cursor: AtomicU64::new(0),
            fresh: AtomicBool::new(false),
            wait: WaitQueue::new(),
        }
    }

    pub fn open(&self, has: usize) {
        self.has.store(has as u32, Ordering::Relaxed);
        self.open.store(true, Ordering::SeqCst);
    }

    pub fn close(&self) {
        self.open.store(false, Ordering::SeqCst);
        self.wait.wake_all();
    }

    fn has(&self, what: usize) -> bool {
        self.has.load(Ordering::Relaxed) & what as u32 != 0
    }

    /// Timer tick: the screen changed.
    pub fn changed(&self) {
        if !self.due.swap(true, Ordering::SeqCst) {
            self.wait.wake_all();
        }
    }

    /// Timer tick: where the pointer is.
    pub fn cursor(&self, x: u32, y: u32, visible: bool) {
        if !self.has(proto::DISPLAY_HAS_CURSOR) {
            return;
        }
        let v = (x & 0xff_ffff) as u64 | ((y & 0xff_ffff) as u64) << 24 | if visible { VISIBLE } else { 0 } | SET;
        if self.cursor.swap(v, Ordering::SeqCst) != v {
            self.again();
        }
    }

    /// The driver may not have the pointer where it belongs.
    fn again(&self) {
        self.fresh.store(true, Ordering::SeqCst);
        self.wait.wake_all();
    }
}

/// RS2API 841.
pub(super) fn wait(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (back, out, ms) = (c.uptr(0), c.uptr(1), c.arg(2));
    let mut w = proto::DisplayWork::default();
    if !c.uread(back, bytes_of_mut(&mut w)) {
        return err::INVALID_ADDRESS;
    }
    // (Clipped to the screen when they are taken again.)
    let left: Vec<_> = w.rects[..(w.count as usize).min(proto::DISPLAY_RECTS)].iter().map(|r| (r[0], r[1], r[0].saturating_add(r[2]), r[1].saturating_add(r[3]))).collect();
    if !left.is_empty() {
        crate::display::requeue_damage(&left);
    }
    let s = &d.screen;
    let deadline = (ms != u32::MAX).then(|| crate::irq::ticks() + (ms as u64 * crate::irq::HZ).div_ceil(1000));
    let (mut open, mut due, mut fresh) = (true, false, false);
    let woke = s.wait.wait_until(deadline, || {
        open = s.open.load(Ordering::SeqCst);
        due |= s.due.swap(false, Ordering::SeqCst);
        fresh |= s.fresh.swap(false, Ordering::SeqCst);
        !open || due || fresh
    });
    if !open {
        return err::INVALID_PARAMETER;
    }
    if !woke && deadline.is_none() {
        return ERROR_INTERRUPT;
    }
    w = proto::DisplayWork::default();
    if due && let Some(fb) = crate::screen::framebuffer() {
        let dm = crate::display::take_damage(fb.width, fb.height);
        for (r, &(x0, y0, x1, y1)) in w.rects.iter_mut().zip(dm.rects()) {
            *r = [x0, y0, x1 - x0, y1 - y0];
            w.count += 1;
            crate::display::count_update(x1 - x0, y1 - y0);
        }
    }
    let at = s.cursor.load(Ordering::SeqCst);
    if at & SET != 0 {
        w.cursor = proto::CURSOR_SET | if at & VISIBLE != 0 { proto::CURSOR_VISIBLE } else { 0 } | if fresh { proto::CURSOR_NEW } else { 0 };
        (w.x, w.y) = (at as u32 & 0xff_ffff, (at >> 24) as u32 & 0xff_ffff);
    }
    if c.uwrite(out, bytes_of(&w)) { 0 } else { err::INVALID_ADDRESS }
}

/// RS2API 842.
pub(super) fn call(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (what, at, w, h) = (c.arg(0), c.uptr(1), c.arg(2), c.arg(3));
    let yes = |ok: bool| if ok { 0 } else { err::ACCESS_DENIED };
    match what {
        proto::DISPLAY_QUERY => {
            let Some(f) = crate::screen::framebuffer() else { return err::ACCESS_DENIED };
            let f = Framebuffer { base: f.base, size: f.size, width: f.width, height: f.height, stride: f.stride, format: f.format };
            if c.uwrite(at, bytes_of(&f)) { 0 } else { err::INVALID_ADDRESS }
        }
        proto::DISPLAY_SHOWS => {
            let mut fb = Framebuffer::default();
            if !c.uread(at, bytes_of_mut(&mut fb)) {
                return err::INVALID_ADDRESS;
            }
            // One that unloads gives the display back as it found it. If the
            // driver before it had ended, that was the framebuffer kept from
            // then, which the adapter does not show any more: the
            // firmware's, then.
            if *d.state.lock() == State::Unloading && !d.in_bars(fb.base, fb.size) {
                let f = crate::boot_info().framebuffer;
                if f.base == 0 || !d.in_bars(f.base, f.size) {
                    return err::ACCESS_DENIED;
                }
                fb = Framebuffer { base: f.base, size: f.size, width: f.width, height: f.height, stride: f.stride, format: f.format };
            }
            yes(crate::ddk::display::shows(&fb, || d.hold_memory(&fb)))
        }
        proto::DISPLAY_MODE => yes(crate::display::set_mode(w, h)),
        proto::DISPLAY_HOST_SIZE => {
            crate::display::host_size_changed();
            0
        }
        _ => err::INVALID_PARAMETER,
    }
}

/// A framebuffer that was a driver's memory.
struct Kept {
    file: String,
    phys: u64,
    size: u64,
    /// The screens drew elsewhere when it was last looked at. (Not freed at
    /// once: a thread may be in the middle of drawing.)
    stale: bool,
}

static KEPT: SpinLock<Vec<Kept>> = SpinLock::new(Vec::new());
/// Held while the screens move to a driver's memory, and while a driver's
/// memory is let go of. Taken after `display`'s own lock.
static MEMORY: Mutex<()> = Mutex::new(());

/// Whether the screens draw into this memory.
fn screens_in(phys: u64, size: u64) -> bool {
    crate::screen::framebuffer().is_some_and(|f| f.base >= phys && f.base < phys + size)
}

/// As [`screens_in`], and they do not move there or away meanwhile.
pub(super) fn shown(phys: u64, size: u64) -> bool {
    let _m = MEMORY.lock();
    screens_in(phys, size)
}

pub(super) fn put_kept(file: &str, phys: u64, size: u64) {
    let mut free = Vec::new();
    {
        let mut l = KEPT.lock();
        l.retain_mut(|k| {
            let here = screens_in(k.phys, k.size);
            if !here && k.stale {
                free.push((k.phys, k.size));
                return false;
            }
            k.stale = !here;
            true
        });
        l.push(Kept { file: String::from(file), phys, size, stale: false });
    }
    for (phys, size) in free {
        (0..size / PAGE).for_each(|i| phys::free(phys + i * PAGE));
    }
}

/// The framebuffer kept from `file`'s driver, if `size` bytes are what the
/// picture in it needs: its address and whole size.
pub(super) fn take_kept(file: &str, size: u64, limit: u64) -> Option<(u64, u64)> {
    let fb = crate::screen::framebuffer()?;
    let need = fb.stride as u64 * 4 * fb.height as u64;
    let mut l = KEPT.lock();
    let i = l.iter().position(|k| k.phys == fb.base && k.file == file && need <= size && size <= k.size && k.phys + k.size <= limit)?;
    let k = l.swap_remove(i);
    Some((k.phys, k.size))
}

/// Whether PM must not be given the memory at `at` to draw into: it is a
/// driver process's, and not its adapter's.
pub fn is_lent(at: u64) -> bool {
    let all: Vec<Arc<Driver>> = DRIVERS.lock().clone();
    all.iter().any(|d| d.dma.lock().iter().any(|&(p, n, _)| at >= p && at < p + n))
}

impl Driver {
    fn in_bars(&self, at: u64, size: u64) -> bool {
        size != 0 && at.checked_add(size).is_some_and(|end| self.functions.lock().iter().any(|f| f.bars.iter().any(|&(b, n)| at >= b && end <= b + n)))
    }

    /// Have what the screens draw into outlive the driver.
    pub(super) fn keep_screen(&self, p: &Process) {
        let _m = MEMORY.lock();
        self.screen.gone.store(true, Ordering::SeqCst);
        let mine = {
            let mut l = self.dma.lock();
            l.iter().position(|&(phys, size, _)| screens_in(phys, size)).map(|i| l.swap_remove(i))
        };
        if let Some((phys, size, at)) = mine {
            p.space.lock().disown64(at);
            put_kept(&self.file, phys, size);
        }
    }

    /// The screens may move to `fb`, which stays the driver's memory while
    /// what this returns is held.
    pub fn hold_memory(&self, fb: &Framebuffer) -> Option<impl Sized + use<>> {
        let g = MEMORY.lock();
        (!self.screen.gone.load(Ordering::SeqCst) && self.is_its_memory(fb.base, fb.size)).then_some(g)
    }

    /// The module's pointer.
    pub fn display_define_cursor(&self, object: u64, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        if !self.screen.has(proto::DISPLAY_HAS_CURSOR) || w > CURSOR_MAX || h > CURSOR_MAX {
            return false;
        }
        let raw = unsafe { core::slice::from_raw_parts(pixels.as_ptr() as *const u8, (w * h * 4) as usize) };
        let ok = self.call(proto::OP_DISPLAY_CURSOR, object, [w as u64, h as u64, hx as u64, hy as u64], raw, 0, Some(DISPLAY_MS)).is_some_and(|a| a.status != 0);
        self.screen.again();
        ok
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    fn is_its_memory(&self, at: u64, size: u64) -> bool {
        let inside = self.in_bars(at, size)
            || size != 0 && at.checked_add(size).is_some_and(|end| self.dma.lock().iter().any(|&(p, n, _)| at >= p && end <= p + n));
        if !inside {
            crate::println!("drvproc: {}: video memory at {at:#x} ({size:#x} bytes) is not its own; refused", self.file);
        }
        inside
    }

    pub fn display_modes(&self, object: u64) -> Vec<(u32, u32)> {
        let Some(a) = self.call(proto::OP_DISPLAY_MODES, object, [0; 4], &[], MODES * 8, Some(DISPLAY_MS)) else { return Vec::new() };
        let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        a.data.chunks_exact(8).map(|m| (word(&m[..4]), word(&m[4..]))).collect()
    }

    pub fn display_set_mode(&self, object: u64, w: u32, h: u32) -> Option<Framebuffer> {
        let a = self.call(proto::OP_DISPLAY_SET_MODE, object, [w as u64, h as u64, 0, 0], &[], size_of::<Framebuffer>(), Some(DISPLAY_MS));
        // (A driver forgets its pointer with a mode.)
        self.screen.again();
        let a = a?;
        let fb: Framebuffer = proto::take(&mut &a.data[..]).filter(|_| a.status != 0)?;
        // (The rest of it `ddk::display` checks.)
        let sound = (fb.width, fb.height) == (w, h) && fb.stride <= 0x1_0000;
        (sound && self.is_its_memory(fb.base, fb.size)).then_some(fb)
    }

    pub fn display_pm_area(&self, object: u64) -> Option<(u64, u64)> {
        let a = self.call(proto::OP_DISPLAY_PM_AREA, object, [0; 4], &[], 0, Some(DISPLAY_MS))?;
        (a.status != 0 && a.vals[0] % PAGE == 0 && self.is_its_memory(a.vals[0], a.vals[1])).then_some((a.vals[0], a.vals[1]))
    }

    pub fn display_preferred(&self, object: u64) -> Option<(u32, u32)> {
        let a = self.call(proto::OP_DISPLAY_PREFERRED, object, [0; 4], &[], 0, Some(DISPLAY_MS))?;
        (a.status != 0).then_some((a.vals[0] as u32, a.vals[1] as u32))
    }
}
