//! The screen under PM: telling the kernel what was drawn (damage), and
//! display mode changes while PM runs.
//!
//! Everything drawn on the screen surface is noted in `State::damage`
//! (gpi's surface does it); when a thread lets go of the PM lock the list
//! goes to the kernel (`Rs2UpdateDisplay`), which copies those areas from
//! the back buffer PM draws into to the screen. While drawing is going on
//! the list is held back, for at most `HOLD_MS`: while windows still have
//! to paint (an update region, or between WinBeginPaint and WinEndPaint),
//! and while a thread that drew has not waited since (for messages, a
//! semaphore, a sleep). The screen then shows a window moved, opened or
//! brought to the top once everything under and in it is painted, not
//! erased first and painted window by window, and what a program draws
//! in steps (Klondike hides a card, lets the table paint over it, then
//! draws the card it drags there) once it is done.
//!
//! When the mode changes (the Display settings program calls
//! `Rs2SetDisplayMode`; the host resizes a virtio-gpu display) the kernel
//! sends EV_MODE: the server takes the new geometry (`Rs2QueryDisplay`),
//! sizes the desktop window, gives the shell's desktop window (the pinned
//! one) and maximized frames the new screen, brings frames that ended up
//! off the screen back, tells the desktop window (WM_SIZE) and repaints
//! everything.

use core::sync::atomic::{AtomicU32, Ordering};

use gpi::{Point, Surface};
use pmwin::{ws, HWND_DESKTOP};

use crate::state::{get, st};
use crate::win::WinSetWindowPos;

#[repr(C)]
#[derive(Default)]
pub struct DisplayInfo {
    pub address: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub flags: u32,
    /// Mode changes so far (Rs2QueryDisplay).
    pub generation: u32,
}

/// The mode generation PM has laid itself out for.
static GENERATION: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

unsafe extern "C" {
    #[link_name = "RS2API.20"]
    fn Rs2UpdateDisplay(rects: *const u32, n: u32) -> u32;
    #[link_name = "RS2API.21"]
    fn Rs2QueryDisplay(info: *mut DisplayInfo) -> u32;
    #[link_name = "RS2API.23"]
    fn Rs2SetDisplayMode(cx: u32, cy: u32) -> u32;
}

/// The longest PM holds back what it drew while windows paint (ms).
const HOLD_MS: u32 = 30;

/// The calling thread let go of the lock: if something was drawn, it is
/// drawing until it waits.
pub fn drew() {
    let Some(s) = get() else { return };
    if s.damage.is_empty() {
        return;
    }
    let (p, t, now) = (crate::state::pid(), crate::shared::tid(), crate::state::now());
    match s.drawing.iter_mut().find(|d| d.0 == p && d.1 == t) {
        Some(d) => d.2 = now,
        None => s.drawing.push((p, t, now)),
    }
}

/// The calling thread is done drawing for now (it waits).
pub fn idle() {
    let Some(s) = get() else { return };
    let (p, t) = (crate::state::pid(), crate::shared::tid());
    s.drawing.retain(|d| !(d.0 == p && d.1 == t));
}

/// Whether drawing is going on: a thread that drew and has not waited
/// since (in the last `HOLD_MS`; one that draws without waiting through
/// PMWIN, or died, counts no longer), or a window that still has to
/// paint: one shown on the screen with an update region (its thread not
/// hung), or a WinBeginPaint not ended.
fn painting(s: &mut crate::state::State, now: u32) -> bool {
    s.drawing.retain(|d| now.wrapping_sub(d.2) < HOLD_MS);
    if !s.drawing.is_empty() {
        return true;
    }
    let waiting: alloc::vec::Vec<(u32, u32)> = s.desk.with_update().map(|w| (w.hwnd, w.queue)).collect();
    let hung = |q: u32| s.queues.get(&q).is_some_and(|q| q.hung);
    let shown = |mut h: u32| loop {
        let Some(w) = s.desk.get(h) else { return false };
        if !w.visible_style() {
            return false;
        }
        if h == HWND_DESKTOP {
            return true;
        }
        h = w.parent;
    };
    waiting.iter().any(|&(h, q)| !hung(q) && shown(h))
        || s.pss.iter().flatten().any(|e| e.gpi.upd.is_some() && (e.gpi.cached || e.gpi.painting))
}

/// Tell the kernel what was drawn on the screen (when the PM lock is
/// let go), unless windows still paint (for at most `HOLD_MS`). Drawing
/// into the shadow buffer is not reported (everything is repainted when
/// PM gets the screen back).
pub fn flush_damage() {
    let Some(s) = get() else { return };
    if s.damage.is_empty() {
        s.damage_held = None;
        return;
    }
    if s.surface.pixels() as usize == s.screen {
        let now = crate::state::now();
        let since = *s.damage_held.get_or_insert(now);
        if now.wrapping_sub(since) < HOLD_MS && painting(s, now) {
            return;
        }
        let h = s.surface.height;
        let mut v = [0u32; 4 * gpi::damage::MAX];
        let rects = s.damage.rects();
        for (i, r) in rects.iter().enumerate() {
            // Framebuffer pixels, rows from the top.
            v[i * 4..i * 4 + 4].copy_from_slice(&[r.left as u32, (h - r.top) as u32, r.right as u32, (h - r.bottom) as u32]);
        }
        unsafe { Rs2UpdateDisplay(v.as_ptr(), rects.len() as u32) };
    }
    s.damage.clear();
    s.damage_held = None;
}

/// Tell the kernel what was drawn now, whether or not windows paint
/// (window animation shows its outlines one after another).
pub fn flush_now() {
    let Some(s) = get() else { return };
    if s.damage.is_empty() || s.surface.pixels() as usize != s.screen {
        return;
    }
    let h = s.surface.height;
    let mut v = [0u32; 4 * gpi::damage::MAX];
    let rects = s.damage.rects();
    for (i, r) in rects.iter().enumerate() {
        v[i * 4..i * 4 + 4].copy_from_slice(&[r.left as u32, (h - r.top) as u32, r.right as u32, (h - r.bottom) as u32]);
    }
    unsafe { Rs2UpdateDisplay(v.as_ptr(), rects.len() as u32) };
    s.damage.clear();
    s.damage_held = None;
}

/// EV_HOSTSIZE: the host wants another size; the kernel picks the
/// display's preferred one (EV_MODE follows).
pub fn host_size() {
    unsafe { Rs2SetDisplayMode(0, 0) };
}

/// The input thread, with the lock, now and then: catch a mode change
/// whose EV_MODE was missed.
pub fn check_mode() {
    let mut info = DisplayInfo::default();
    if unsafe { Rs2QueryDisplay(&mut info) } == 0 && info.generation != GENERATION.load(core::sync::atomic::Ordering::Relaxed) {
        apply(info);
    }
}

/// EV_MODE (the input thread, with the lock): the screen has a new size.
pub fn mode_changed() {
    let mut info = DisplayInfo::default();
    if unsafe { Rs2QueryDisplay(&mut info) } == 0 {
        apply(info);
    }
}

fn apply(info: DisplayInfo) {
    GENERATION.store(info.generation, core::sync::atomic::Ordering::Relaxed);
    let s = st();
    let (ow, oh) = (s.surface.width, s.surface.height);
    let (w, h) = (info.width as i32, info.height as i32);
    // Windows stay on the main screen when one below it comes or goes.
    let below = s.main_screen().bottom;
    s.main_rows = (info.flags >> 16) as i32;
    let shadowed = s.surface.pixels() as usize != s.screen;
    s.screen = info.address as usize;
    let mut surface = unsafe { Surface::new(info.address as *mut u32, w, h, info.stride as i32, info.flags & 1 != 0) };
    unsafe {
        surface.set_damage(&mut s.damage);
        surface.set_palette(s.surface.palette());
    }
    s.shadow = alloc::vec::Vec::new();
    s.surface = surface;
    let up = s.main_screen().bottom - below;
    s.damage.clear();
    crate::pointer::forget(s);
    if shadowed {
        // A text session has the screen: keep drawing into memory.
        crate::state::to_shadow();
    }
    s.pointer = Point::new(s.pointer.x.min(w - 1), s.pointer.y.min(h - 1));
    s.desk.set_pos(HWND_DESKTOP, 0, 0, w, h);
    crate::trace(format_args!("display: {ow}x{oh} -> {w}x{h}"));
    // Top-level windows: the shell's desktop and maximized frames cover
    // the new screen; others are kept (partly) on it.
    let tops: alloc::vec::Vec<u32> = s.desk.get(HWND_DESKTOP).map_or(alloc::vec::Vec::new(), |d| d.children.clone());
    for t in tops {
        let Some(win) = st().desk.get(t) else { continue };
        let (x, was, cx, cy, style) = (win.x, win.y, win.cx, win.cy, win.style);
        let y = was + up;
        if t == st().desk.pinned || (x, was, cx, cy) == (0, 0, ow, oh) {
            WinSetWindowPos(t, 0, 0, 0, w, h, 0x0003);
        } else if style & ws::MAXIMIZED != 0 && st().frames.contains_key(&t) {
            let (bx, by) = crate::frame::border_of(t);
            let r = st().screen_at(y + cy / 2);
            WinSetWindowPos(t, 0, r.left - bx, r.bottom - by, r.width() + 2 * bx, r.height() + 2 * by, 0x0003);
        } else if style & ws::MINIMIZED == 0 {
            // At least 64 pixels of it on the screen, its top edge (the
            // title bar) below the top of the screen.
            let nx = x.min(w - 64).max(64 - cx);
            let ny = (y + cy).min(h) - cy;
            // (One that was on the lower screen comes up to this one.)
            let ny = if up < 0 && was + cy / 2 < below { ny.max(0) } else { ny.max(64 - cy) };
            if (nx, ny) != (x, was) {
                WinSetWindowPos(t, 0, nx, ny, 0, 0, 0x0002);
            }
        } else if x >= w || y >= h || up != 0 {
            WinSetWindowPos(t, 0, x.min(w - cx.min(w)), y.min(h - cy.min(h)).max(0), 0, 0, 0x0002);
        }
    }
    let pack = |a: i32, b: i32| (a as u32 & 0xffff) | (b as u32) << 16;
    crate::msg::post(HWND_DESKTOP, 0x0007, pack(ow, oh), pack(w, h));
    // WM_SYSVALUECHANGED (SV_CXSCREEN to SV_CYSCREEN) to every window:
    // bars along the screen's edges place themselves again.
    crate::msg::WinBroadcastMsg(HWND_DESKTOP, 0x002d, 20, 21, 0x0004);
    let all = gpi::Rect::new(0, 0, w, h);
    st().desk.invalidate_screen(all);
    for win in st().desk.all_mut() {
        win.ghost = pmwin::Region::new();
    }
    crate::pointer::draw(st());
}

// ---- Direct access for the host GPU ----

/// The window a thread of this process has direct access to
/// (Rs2WinDirectBegin; 0: none), the thread, and the window's device
/// rectangle. Only read and written under the PM lock, which the access
/// holds throughout.
static DIRECT_HWND: AtomicU32 = AtomicU32::new(0);
static DIRECT_TID: AtomicU32 = AtomicU32::new(0);
static DIRECT_RECT: [core::sync::atomic::AtomicI32; 4] = [const { core::sync::atomic::AtomicI32::new(0) }; 4];

/// Rs2WinDirectBegin(hwnd, pInfo): let the caller write the window's
/// pels into the screen's back buffer itself (EGL.DLL has the host GPU
/// copy a frame there: the kernel's SCREEN_BO, docs/GPU.md), when it can
/// be done right: PM draws on the screen (not into its shadow buffer), in
/// true colour with blue in the low byte, and the whole window can be
/// seen (one rectangle, nothing over it, nothing off the screen). Then
/// TRUE, with pInfo = { x, y (rows from the top), cx, cy, the screen's
/// bytes per row, the byte offset of the window's top-left pel, the
/// screen's width and height } (8 ULONGs: a window that is the whole
/// screen can be shown by the GPU itself, the kernel's SCANOUT), and the
/// PM lock held, the pointer hidden, until Rs2WinDirectEnd: unlike
/// every other export these two keep the lock while the caller runs, so
/// it must call Rs2WinDirectEnd soon (after the GPU's copy, a
/// millisecond or two) and do nothing else in PM in between. FALSE (and
/// nothing held) otherwise: the caller presents with GpiDrawBits.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinDirectBegin(hwnd: u32, info: *mut u32) -> u32 {
    let Some(s) = get() else { return 0 };
    if info.is_null() || s.surface.pixels() as usize != s.screen || s.surface.red_low || !s.surface.palette().is_null() {
        return 0;
    }
    if DIRECT_HWND.load(Ordering::Relaxed) != 0 || s.desk.get(hwnd).is_none() {
        return 0;
    }
    let r = s.desk.screen_rect(hwnd);
    let vis = s.desk.visible_region(hwnd, true);
    if r.is_empty() || vis.rects.as_slice() != [r] || r.intersect(&s.surface.bounds()) != r {
        return 0;
    }
    let stride = s.surface.stride as u32 * 4;
    let top = (s.surface.height - r.top) as u32;
    let v = [
        r.left as u32,
        top,
        r.width() as u32,
        r.height() as u32,
        stride,
        top * stride + r.left as u32 * 4,
        s.surface.width as u32,
        s.surface.height as u32,
    ];
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), info, v.len()) };
    // Held past this call's own leave, until Rs2WinDirectEnd.
    crate::lock::enter_quiet();
    crate::pointer::hide(s);
    for (a, v) in DIRECT_RECT.iter().zip([r.left, r.bottom, r.right, r.top]) {
        a.store(v, Ordering::Relaxed);
    }
    DIRECT_TID.store(crate::shared::tid(), Ordering::Relaxed);
    DIRECT_HWND.store(hwnd, Ordering::Relaxed);
    1
}

/// Rs2WinDirectEnd(hwnd, fDrew): the end of Rs2WinDirectBegin's access:
/// the window's rectangle is shown (when fDrew), the pointer comes back
/// and the lock goes.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinDirectEnd(hwnd: u32, drew: u32) -> u32 {
    if hwnd == 0 || DIRECT_HWND.load(Ordering::Relaxed) != hwnd || DIRECT_TID.load(Ordering::Relaxed) != crate::shared::tid() {
        return 0;
    }
    DIRECT_HWND.store(0, Ordering::Relaxed);
    let [l, b, rt, t] = DIRECT_RECT.each_ref().map(|a| a.load(Ordering::Relaxed));
    let r = gpi::Rect::new(l, b, rt, t);
    let s = st();
    if drew != 0 {
        s.damage.add(r);
    }
    crate::pointer::show(s);
    crate::lock::leave_quiet();
    1
}
