//! Routing raw input (the PM server's input thread): every key and mouse
//! event goes straight to the queue of the thread that owns the target
//! window at the moment it happens. Nothing waits for the previous event
//! to be processed, so a thread that stops reading its queue only loses
//! its own input.
//!
//! Frames whose thread does not respond are handled here: a click
//! activates them (WM_ACTIVATE and friends are posted for later), their
//! title bar and sizing border move and size them, their min/max buttons
//! hide them.

use gpi::Point;
use pmwin::HWND_DESKTOP;

use crate::frame::{self, FID_MINMAX, FID_SYSMENU, FID_TITLEBAR};
use crate::msg::post_queue;
use crate::state::{st, QMsg};
use crate::win::{self, *};
use crate::{menu, pointer};

/// INPUTEVENT from Rs2ReadInput.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Input {
    pub kind: u16,
    pub flags: u16,
    pub a: u32,
    pub b: u32,
    pub time: u32,
}

pub const EV_KEY: u16 = 1;
pub const EV_MOUSE: u16 = 2;
pub const EV_REPAINT: u16 = 3;
pub const EV_PROCEXIT: u16 = 4;
pub const EV_BACKGROUND: u16 = 5;
pub const EV_MODE: u16 = 6;
pub const EV_HOSTSIZE: u16 = 7;
/// A session was started in front of PM's (`a` = its process): with
/// type-ahead on, keys are held for it (`StartLock`).
pub const EV_STARTED: u16 = 8;
/// The mouse wheel turned: `a` notches up (negative down), `b` notches
/// right, flags as EV_MOUSE's.
pub const EV_WHEEL: u16 = 9;
/// The power button was pressed.
pub const EV_POWER: u16 = 10;
/// (rs2-private) To the client of the desktop's window
/// (Rs2SetDesktopWindow): the power button, ask about shutting down.
pub const WM_RS2_POWER: u32 = 0x0ffb;

fn pack(x: i32, y: i32) -> u32 {
    (x as u32 & 0xffff) | (y as u32) << 16
}

/// Input played back by a journal playback hook (not recorded again).
pub static PLAYBACK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Post an input message to the window's queue, stamped with the
/// pointer position and time of the event. The system queue's messages
/// as IBM's PM has them (mouse moves, buttons, WM_CHAR) are marked for
/// the journal record hook.
pub fn post_input(h: u32, msg: u32, mp1: u32, mp2: u32, time: u32) {
    post_flagged(h, msg, mp1, mp2, time, 0);
}

/// The same, with more bits in QMSG.reserved (QMSG_REPEAT).
fn post_flagged(h: u32, msg: u32, mp1: u32, mp2: u32, time: u32, flags: u32) {
    let s = st();
    let q = s.queue_of(h);
    let p = s.pointer;
    let raw = (WM_MOUSEMOVE..=WM_CHAR).contains(&msg) && !PLAYBACK.load(core::sync::atomic::Ordering::Relaxed);
    let reserved = flags | crate::hooks::QMSG_SYSQ | if raw { crate::hooks::QMSG_INPUT } else { 0 };
    post_queue(q, QMsg { hwnd: h, msg, mp1, mp2, time, x: p.x, y: p.y, reserved });
}

/// WinJiggleMouse() (PMWIN 1005, IBM's Win32JiggleMouse): a mouse move
/// where the pointer is, so that the window under it sets the pointer's
/// shape again (MMPARTS calls it after its busy pointer).
#[unsafe(no_mangle)]
pub extern "C" fn WinJiggleMouse() -> u32 {
    let s = st();
    let p = s.pointer;
    let target = if s.capture != 0 { s.capture } else { s.desk.window_at(p) };
    if target == 0 || !in_sysmodal(target) || (s.capture == 0 && !input_enabled(target)) {
        return 1;
    }
    let o = st().desk.origin(target);
    post_input(target, WM_MOUSEMOVE, pack(p.x - o.x, p.y - o.y), 0, crate::state::now());
    1
}

/// A mouse event: the pointer moved to `p` and/or the buttons changed.
pub fn mouse(p: Point, buttons: u8, shift: u8, time: u32) {
    // Mouse messages carry KC_SHIFT, KC_CTRL and KC_ALT in mp2's high word.
    let kc = (if shift & 0x3 != 0 { 0x08 } else { 0 }) | (if shift & 0x4 != 0 { 0x10 } else { 0 }) | (if shift & 0x8 != 0 { 0x20 } else { 0 });
    let mp2 = (kc as u32) << 16;
    let s = st();
    // SV_SWAPBUTTON: the right button is button 1 (left-handed).
    let buttons = if s.sysvals.get(&0).is_some_and(|&v| v != 0) { (buttons & !3) | (buttons & 1) << 1 | (buttons >> 1 & 1) } else { buttons };
    pointer::move_to(s, p);
    let prev = core::mem::replace(&mut s.buttons, buttons);
    // VK_BUTTON1..3.
    for i in 0..3 {
        set_key(s, 1 + i, buttons >> i & 1 != 0);
    }
    note_shift(s, shift as u32);
    let down = buttons & !prev;
    let up = prev & !buttons;
    // Moving or sizing a frame.
    if s.drag.is_some() {
        frame::track(p, buttons);
        return;
    }
    // A window of a thread that does not respond keeps no capture.
    if s.capture != 0 && s.is_hung(s.capture) {
        s.capture = 0;
    }
    let target = if s.capture != 0 { s.capture } else { s.desk.window_at(p) };
    if target == 0 {
        return;
    }
    // A system-modal window (the Workplace Shell's lockup) takes all
    // input: windows outside it get none.
    if !in_sysmodal(target) {
        return;
    }
    // A window the pointer comes to starts with the arrow (its
    // WM_MOUSEMOVE processing may set another shape).
    if st().ptr_window != target {
        st().ptr_window = target;
        if st().capture == 0 {
            pointer::set_system(pmwin::sysptr::SPTR_ARROW);
        }
    }
    // Disabled windows (the owner of a modal dialog) get no input; a
    // click brings up the window that disabled it.
    if s.capture == 0 && !input_enabled(target) {
        if down != 0 {
            let top = win::top_level(target);
            let modal = st().desk.get(HWND_DESKTOP).and_then(|w| {
                w.children.iter().rev().copied().find(|&c| st().desk.get(c).is_some_and(|x| x.owner == top && x.visible_style()))
            });
            if let Some(d) = modal {
                win::activate(d);
            }
        }
        return;
    }
    if down & 1 != 0 && st().is_hung(target) {
        let (lt, lp, lb) = st().last_click;
        let dbl = lb == 1 && time.wrapping_sub(lt) < dbl_time() && (lp.x - p.x).abs() < 4 && (lp.y - p.y).abs() < 4;
        if hung_click(target, p, dbl) {
            st().last_click = if dbl { (0, Point::new(-100, -100), 0) } else { (time, p, 1) };
            return;
        }
    }
    let o = st().desk.origin(target);
    let mp1 = pack(p.x - o.x, p.y - o.y);
    let no_activate = st().desk.get(win::top_level(target)).is_some_and(|w| w.style & pmwin::ws::NOACTIVATE != 0);
    if down & 1 != 0 && target != HWND_DESKTOP && st().capture == 0 && !menu::is_menu(target) && !no_activate {
        win::activate(target);
    }
    if down == 0 && up == 0 {
        post_input(target, WM_MOUSEMOVE, mp1, mp2, time);
        ext_move(p, mp2, time);
    }
    // Button 1 left, 2 right, 3 middle: WM_BUTTONnDOWN = 0x71 + 3(n-1),
    // a second press nearby within SV_DBLCLKTIME is WM_BUTTONnDBLCLK.
    for (bit, n) in [(1u8, 0u32), (2, 1), (4, 2)] {
        if down & bit != 0 {
            let (lt, lp, lb) = st().last_click;
            let dbl = lb == bit && time.wrapping_sub(lt) < dbl_time() && (lp.x - p.x).abs() < 4 && (lp.y - p.y).abs() < 4;
            st().last_click = if dbl { (0, Point::new(-100, -100), 0) } else { (time, p, bit) };
            let msg = if dbl { WM_BUTTON1DOWN + 2 } else { WM_BUTTON1DOWN } + 3 * n;
            post_input(target, msg, mp1, mp2, time);
            ext_down(target, msg, p, time);
            translate(target, msg, mp1, mp2, time);
        }
        if up & bit != 0 {
            let msg = WM_BUTTON1UP + 3 * n;
            post_input(target, msg, mp1, mp2, time);
            ext_up(target, msg, p, mp1, mp2, time);
            translate(target, msg, mp1, mp2, time);
        }
    }
}

// ---- The mouse wheel ----
//
// IBM's PM has no wheel message. OS/2's wheel mouse drivers (AMouse and
// the like) scroll the scroll bar of the window under the pointer by
// sending its owner WM_VSCROLL / WM_HSCROLL, which every PM program
// understands. rs2 posts the window under the pointer WM_RS2_WHEEL (or
// WM_RS2_HWHEEL), and WinDefWindowProc does that: a window that does not
// handle it scrolls its own scroll bar, else hands it to its parent, so
// it comes to the frame's FID_VERTSCROLL. The Win32 layer makes it
// WM_MOUSEWHEEL (WM_MOUSEHWHEEL) for its windows.

/// The wheel turned under the pointer: mp1 the pointer's position in
/// desktop coordinates, mp2 the amount (WHEEL_DELTA, 120, a notch;
/// positive away from the user) in the low word and the KC_ shift flags
/// in the high word, as mouse messages have them.
pub const WM_RS2_WHEEL: u32 = 0x0ff9;
/// A horizontal (tilt) wheel: positive to the right.
pub const WM_RS2_HWHEEL: u32 = 0x0ffa;
/// Amount of one notch.
pub const WHEEL_DELTA: i32 = 120;
/// Lines a notch scrolls (Windows' SPI_GETWHEELSCROLLLINES default).
pub const WHEEL_LINES: i32 = 3;

/// KC_SHIFT, KC_CTRL and KC_ALT of the raw event's shift state.
fn kc_flags(shift: u8) -> u32 {
    (if shift & 0x3 != 0 { 0x08 } else { 0 }) | (if shift & 0x4 != 0 { 0x10 } else { 0 }) | (if shift & 0x8 != 0 { 0x20 } else { 0 })
}

/// EV_WHEEL: `v` notches up, `h` notches right.
fn wheel(v: i32, h: i32, shift: u8, time: u32) {
    let s = st();
    note_shift(s, shift as u32);
    if s.drag.is_some() {
        return;
    }
    let p = s.pointer;
    let target = if s.capture != 0 { s.capture } else { s.desk.window_at(p) };
    if target == 0 || !in_sysmodal(target) || (s.capture == 0 && !input_enabled(target)) {
        return;
    }
    let mp1 = pack(p.x, p.y);
    let kc = kc_flags(shift) << 16;
    for (n, msg) in [(v, WM_RS2_WHEEL), (h, WM_RS2_HWHEEL)] {
        if n != 0 {
            let amount = (n * WHEEL_DELTA).clamp(-0x8000, 0x7fff);
            post_input(target, msg, mp1, amount as u16 as u32 | kc, time);
        }
    }
}

fn is_class(h: u32, name: &[u8]) -> bool {
    let s = st();
    s.desk.get(h).and_then(|w| s.classes.get(w.class as usize)).is_some_and(|c| c.name == name)
}

/// A scroll bar of window `h` for the wheel: `h` itself, or for a frame
/// its FID_VERTSCROLL / FID_HORZSCROLL, or for another window (a list
/// box, an MLE, a container) a child scroll bar, which must be visible
/// and enabled.
fn wheel_bar(h: u32, vertical: bool) -> Option<u32> {
    use crate::ctl;
    let fits = |b: u32| is_class(b, b"#8") && (ctl::style(b) & 1 != 0) == vertical;
    if fits(h) {
        return Some(h);
    }
    let frame = st().desk.get(h).and_then(|w| st().classes.get(w.class as usize)).is_some_and(|c| frame::is_frame_class(&c.name));
    let fid = if vertical { frame::FID_VERTSCROLL } else { frame::FID_HORZSCROLL };
    let kids = st().desk.get(h).map(|w| w.children.clone()).unwrap_or_default();
    kids.into_iter().rev().find(|&b| {
        fits(b)
            && (!frame || ctl::id(b) == fid)
            && ctl::style(b) & pmwin::ws::VISIBLE != 0
            && ctl::enabled(b)
    })
}

/// WinDefWindowProc for WM_RS2_WHEEL and WM_RS2_HWHEEL: scroll a scroll
/// bar of the window (WM_VSCROLL / WM_HSCROLL to its owner, SB_LINEUP or
/// SB_LINEDOWN three times a notch, then SB_ENDSCROLL), else pass the
/// message to the parent. Returns whether something scrolled.
pub fn default_wheel(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    use crate::ctl;
    let vertical = msg == WM_RS2_WHEEL;
    let Some(bar) = wheel_bar(h, vertical) else {
        let parent = ctl::parent(h);
        if parent == 0 || parent == HWND_DESKTOP || parent == pmwin::HWND_OBJECT {
            return 0;
        }
        return crate::msg::send(parent, msg, mp1, mp2);
    };
    const SBM_QUERYPOS: u32 = 0x01a2;
    let amount = mp2 as i16 as i32;
    let lines = (amount.abs() * WHEEL_LINES / WHEEL_DELTA).max(1);
    // Up the wheel is up the document (SB_LINEUP, 1); right is
    // SB_LINERIGHT (2).
    let cmd = if (amount > 0) == vertical { 1 } else { 2 };
    let (owner, id) = (ctl::owner(bar), ctl::id(bar));
    let wm = if vertical { ctl::WM_VSCROLL } else { ctl::WM_HSCROLL };
    for _ in 0..lines {
        let pos = crate::msg::send(bar, SBM_QUERYPOS, 0, 0) & 0xffff;
        crate::msg::send(owner, wm, id, pos | cmd << 16);
    }
    let pos = crate::msg::send(bar, SBM_QUERYPOS, 0, 0) & 0xffff;
    crate::msg::send(owner, wm, id, pos | 7 << 16);
    1
}

// ---- Extended mouse messages ----
//
// As IBM's PMWIN makes them (ProcessSQmsg, TranslateMouseMsg): after a
// button goes up where it went down (within the double-click time, inside
// an icon-sized box, on the same window) WM_BUTTONnCLICK; when the
// pointer leaves the double-click box with the button down
// WM_BUTTONnMOTIONSTART, and WM_BUTTONnMOTIONEND when it goes up. The
// mouse mapping then turns these into WM_SINGLESELECT, WM_OPEN,
// WM_CONTEXTMENU, WM_BEGINDRAG and so on. OS/2's Mahjongg selects tiles
// on WM_BUTTON1CLICK.

const WM_BUTTON1MOTIONSTART: u32 = 0x0411;
const WM_BUTTON1CLICK: u32 = 0x0413;
const WM_MOUSEENTER: u32 = 0x041e;
const WM_MOUSELEAVE: u32 = 0x041f;

/// IBM's default mouse mapping: (message, required KC_ flags in mp2's high
/// word or -1 for any, what it becomes).
const MOUSE_MAP: [(u32, i32, u32); 9] = [
    (0x0414, -1, 0x0420),   // button 2 motion start: WM_BEGINDRAG
    (0x0415, -1, 0x0421),   // button 2 motion end: WM_ENDDRAG
    (0x0413, -1, 0x0422),   // button 1 click: WM_SINGLESELECT
    (0x0073, -1, 0x0423),   // button 1 double click: WM_OPEN
    (0x0416, 0, 0x0424),    // button 2 click: WM_CONTEXTMENU
    (0x0074, 0x20, 0x0429), // Alt+button 2 down: WM_PICKUP
    (0x0071, 0x20, 0x0426), // Alt+button 1 down: WM_TEXTEDIT
    (0x0411, -1, 0x0427),   // button 1 motion start: WM_BEGINSELECT
    (0x0412, -1, 0x0428),   // button 1 motion end: WM_ENDSELECT
];

struct Ext {
    /// The press that may become a click: its message, window, deadline
    /// and box.
    click: Option<(u32, u32, u32, gpi::Rect)>,
    /// The press that may become a motion: its message, window, box, and
    /// whether MOTIONSTART went out.
    motion: Option<(u32, u32, gpi::Rect, bool)>,
    /// The window the pointer was last over (WM_MOUSEENTER/LEAVE).
    over: u32,
}

static mut EXT: Ext = Ext { click: None, motion: None, over: 0 };

fn ext() -> &'static mut Ext {
    unsafe { &mut *core::ptr::addr_of_mut!(EXT) }
}

fn around(p: Point, cx: i32, cy: i32) -> gpi::Rect {
    gpi::Rect::new(p.x - cx / 2, p.y - cy / 2, p.x + cx / 2 + 1, p.y + cy / 2 + 1)
}

/// The mouse mapping: post what a mouse message stands for.
fn translate(h: u32, msg: u32, mp1: u32, mp2: u32, time: u32) {
    for &(trigger, kc, out) in &MOUSE_MAP {
        if trigger == msg && (kc < 0 || kc as u32 == mp2 >> 16) {
            post_input(h, out, mp1, mp2, time);
        }
    }
}

fn ext_post(h: u32, msg: u32, mp1: u32, mp2: u32, time: u32) {
    if st().desk.exists(h) {
        post_input(h, msg, mp1, mp2, time);
        translate(h, msg, mp1, mp2, time);
    }
}

fn ext_down(h: u32, msg: u32, p: Point, time: u32) {
    let e = ext();
    let dbl = (msg - WM_BUTTON1DOWN) % 3 == 2;
    if dbl {
        // A double click ends the click (no WM_BUTTONnCLICK for its up).
        e.click = None;
        return;
    }
    let (cxi, cyi) = (st_sysval(SV_CXICON), st_sysval(SV_CYICON));
    e.click = Some((msg, h, time.wrapping_add(500), around(p, cxi, cyi)));
    if e.motion.is_none() {
        e.motion = Some((msg, h, around(p, 4, 4), false));
    }
}

fn ext_move(p: Point, mp2: u32, time: u32) {
    let e = ext();
    let target = if st().capture != 0 { st().capture } else { st().desk.window_at(p) };
    if target != e.over {
        if e.over != 0 && st().desk.exists(e.over) {
            post_input(e.over, WM_MOUSELEAVE, e.over, target, time);
        }
        post_input(target, WM_MOUSEENTER, target, e.over, time);
        e.over = target;
    }
    if let Some((msg, h, r, started)) = e.motion {
        if !started && !r.contains(p) {
            e.motion = Some((msg, h, r, true));
            if st().desk.exists(h) {
                // Where the motion started, in the window's coordinates.
                let o = st().desk.origin(h);
                let c = Point::new((r.left + r.right - 1) / 2, (r.bottom + r.top - 1) / 2);
                let n = (msg - WM_BUTTON1DOWN) / 3;
                ext_post(h, WM_BUTTON1MOTIONSTART + 3 * n, pack(c.x - o.x, c.y - o.y), mp2, time);
            }
        }
    }
}

fn ext_up(h: u32, msg: u32, p: Point, mp1: u32, mp2: u32, time: u32) {
    let e = ext();
    let n = (msg - WM_BUTTON1UP) / 3;
    if let Some((m, mh, _, started)) = e.motion {
        if msg == m + 1 {
            e.motion = None;
            if started {
                ext_post(mh, WM_BUTTON1MOTIONSTART + 1 + 3 * n, mp1, mp2, time);
            }
        }
    }
    if let Some((m, ch, deadline, r)) = e.click {
        if msg == m + 1 {
            e.click = None;
            if ch == h && (time.wrapping_sub(deadline) as i32) <= 0 && r.contains(p) {
                ext_post(h, WM_BUTTON1CLICK + 3 * n, mp1, mp2, time);
            }
        }
    }
}

const SV_CXICON: i32 = 38;
const SV_CYICON: i32 = 39;

fn st_sysval(i: i32) -> i32 {
    crate::misc::WinQuerySysValue(HWND_DESKTOP, i)
}

/// Button 1 pressed on a window whose thread does not respond: the
/// server activates its frame and moves, sizes or hides it itself.
/// Returns true if the click was used up here.
fn hung_click(target: u32, p: Point, dbl: bool) -> bool {
    let top = win::top_level(target);
    if top != 0 && top != HWND_DESKTOP {
        win::activate(top);
    }
    let s = st();
    let Some(w) = s.desk.get(target) else { return false };
    let parent_is_frame = s.frames.contains_key(&w.parent);
    let frame_h = if parent_is_frame { w.parent } else { target };
    match w.id {
        FID_TITLEBAR if parent_is_frame => {
            frame::start_drag_at(frame_h, 0, p);
            true
        }
        FID_MINMAX if parent_is_frame => {
            let o = s.desk.origin(target);
            match menu::item_id_at(target, Point::new(p.x - o.x, p.y - o.y)) {
                Some(frame::SC_MINIMIZE) => frame::minimize(frame_h),
                Some(frame::SC_MAXIMIZE) => frame::maximize(frame_h, true),
                Some(frame::SC_RESTORE) => frame::restore(frame_h),
                _ => win::show(frame_h, false),
            }
            true
        }
        _ if frame::is_minimized(target) => {
            if dbl {
                frame::restore(target);
            } else {
                frame::start_drag_at(target, 0, p);
            }
            true
        }
        FID_SYSMENU if parent_is_frame => true,
        _ if s.frames.contains_key(&target) => {
            let o = s.desk.origin(target);
            let e = frame::edges_at(target, Point::new(p.x - o.x, p.y - o.y));
            if e != 0 && frame::fcf(target) & frame::FCF_SIZEBORDER != 0 {
                frame::start_drag_at(target, e, p);
            }
            true
        }
        // A click in the client waits in the queue like any input.
        _ => false,
    }
}

/// No system-modal window is set, or the window is it, in it or owned
/// by it (its message boxes).
pub fn in_sysmodal(h: u32) -> bool {
    let s = st();
    let m = s.sysmodal;
    if m == 0 || !s.desk.exists(m) {
        return true;
    }
    let mut cur = h;
    for _ in 0..64 {
        if cur == m {
            return true;
        }
        let Some(w) = s.desk.get(cur) else { return false };
        cur = if w.parent != HWND_DESKTOP && w.parent != 0 { w.parent } else { w.owner };
        if cur == 0 || cur == HWND_DESKTOP {
            return false;
        }
    }
    false
}

/// Neither the window nor one of its ancestors is disabled.
fn input_enabled(h: u32) -> bool {
    let s = st();
    let mut cur = h;
    while let Some(w) = s.desk.get(cur) {
        if w.style & pmwin::ws::DISABLED != 0 {
            return false;
        }
        cur = w.parent;
    }
    true
}

/// A key: WM_CHAR to the window that has the focus now (or the active
/// window), whether or not its thread keeps up. Ctrl+Esc opens the
/// window list.
pub fn key(ev: &Input) {
    // Special Needs' acceptance delay may hold a press back (access.rs).
    for e in crate::access::special_needs(ev) {
        // Alt+Tab and Alt+Esc switch windows.
        if crate::access::switch_key(&e) {
            continue;
        }
        if hold(&e) {
            continue;
        }
        key_now(&e);
    }
}

fn key_now(ev: &Input) {
    const KC_CHAR: u32 = 0x0001;
    const KC_VIRTUALKEY: u32 = 0x0002;
    const KC_SCANCODE: u32 = 0x0004;
    const KC_SHIFT: u32 = 0x0008;
    const KC_CTRL: u32 = 0x0010;
    const KC_ALT: u32 = 0x0020;
    const KC_KEYUP: u32 = 0x0040;
    let ch = ev.a & 0xff;
    let scan = (ev.a >> 8) & 0xff;
    let up = ev.a >> 24 & 1 != 0;
    let shift = ev.flags as u32;
    if scan == 0x01 && shift & 0x4 != 0 {
        if !up && in_sysmodal(0) {
            crate::server::window_list();
        }
        return;
    }
    // Ctrl+letter arrives as a control character; PM reports the letter.
    let ch = if shift & 0x4 != 0 && (1..=26).contains(&ch) {
        ch + if shift & 0x3 != 0 { b'A' as u32 - 1 } else { b'a' as u32 - 1 }
    } else {
        ch
    };
    let mut fs = KC_SCANCODE;
    // 0xE0 with the extended bit is a grey key; without it, a character.
    let extended = (ev.a >> 16) & 0x02 != 0;
    if ch != 0 && !(ch == 0xe0 && extended) {
        fs |= KC_CHAR;
    }
    if shift & 0x3 != 0 {
        fs |= KC_SHIFT;
    }
    if shift & 0x4 != 0 {
        fs |= KC_CTRL;
    }
    if shift & 0x8 != 0 {
        fs |= KC_ALT;
    }
    if up {
        fs |= KC_KEYUP;
    }
    let vkey = virtual_key(scan, ch);
    if vkey != 0 {
        fs |= KC_VIRTUALKEY;
    }
    let s = st();
    note_shift(s, shift);
    let k = &mut s.phys[scan as usize];
    let repeat = if !up && *k & 0x80 != 0 { crate::hooks::QMSG_REPEAT } else { 0 };
    *k = if up { *k & 0x01 } else { 0x81 };
    // (The shift and lock keys' states are note_shift's.)
    if vkey != 0 && !matches!(vkey, 0x09..=0x0b | 0x0e | 0x1c | 0x1d) {
        set_key(s, vkey as usize, !up);
    }
    // PrtSc prints a window (prtscr.rs) when SV_PRINTSCREEN is on; the
    // key is not passed on (IBM's CheckPrintScreen).
    if vkey == 0x19 && !up && fs & (KC_CTRL | KC_ALT) == 0 && s.sysvals.get(&97).is_none_or(|&v| v != 0) {
        crate::server::print_screen();
        return;
    }
    let mut target = if s.focus != 0 { s.focus } else { s.active };
    if !in_sysmodal(target) {
        target = s.sysmodal;
    }
    if target != 0 && input_enabled(target) && crate::viowin::key(target, ev) {
        return;
    }
    if target != 0 && input_enabled(target) {
        // The character in the code page of the window's queue (the
        // keyboard's may differ: WinSetCp).
        let kcp = ev.b as u16;
        let qcp = s.queues.get(&s.queue_of(target)).map_or(850, |q| q.cp) as u16;
        let ch = if fs & KC_CHAR != 0 && ch >= 0x80 && kcp != 0 && kcp != qcp {
            uls::ucs_to_cp(qcp, uls::cp_to_ucs(kcp, ch as u8)).map_or(ch, |b| b as u32)
        } else {
            ch
        };
        post_flagged(target, WM_CHAR, fs | 1 << 16 | scan << 24, (if fs & KC_CHAR != 0 { ch } else { 0 }) | vkey << 16, ev.time, repeat);
    }
}

/// A virtual key went down or up: the toggle bit flips on each press.
fn set_key(s: &mut crate::state::State, vk: usize, down: bool) {
    let k = &mut s.keys[vk];
    if down && *k & 0x80 == 0 {
        *k ^= 0x01;
        s.pressed[vk] = true;
    }
    *k = (*k & 0x01) | if down { 0x80 } else { 0 };
}

/// The shift keys' states from a KBD shift state (shift, Ctrl, Alt down;
/// Scroll, Num and Caps Lock on).
fn note_shift(s: &mut crate::state::State, shift: u32) {
    set_key(s, 0x09, shift & 0x3 != 0); // VK_SHIFT
    set_key(s, 0x0a, shift & 0x4 != 0); // VK_CTRL
    set_key(s, 0x0b, shift & 0x8 != 0); // VK_ALT
    for (vk, bit) in [(0x1e, 0x10), (0x1d, 0x20), (0x0e, 0x40)] {
        // VK_SCRLLOCK, VK_NUMLOCK, VK_CAPSLOCK.
        let k = &mut s.keys[vk];
        *k = (*k & 0x80) | (shift & bit != 0) as u8;
    }
}

/// VK_* for the keys that have one (set-1 scan codes).
fn virtual_key(scan: u32, ch: u32) -> u32 {
    match (scan, ch) {
        (0x0e, _) => 0x05, // VK_BACKSPACE
        (0x0f, _) if ch == 0 => 0x07, // VK_BACKTAB
        (0x0f, _) => 0x06, // VK_TAB
        (0x1c, _) => 0x08, // VK_NEWLINE
        (0x01, _) => 0x0f, // VK_ESC
        (0x39, _) => 0x10, // VK_SPACE
        (0x49, 0 | 0xe0) => 0x11, // VK_PAGEUP
        (0x51, 0 | 0xe0) => 0x12, // VK_PAGEDOWN
        (0x4f, 0 | 0xe0) => 0x13, // VK_END
        (0x47, 0 | 0xe0) => 0x14, // VK_HOME
        (0x4b, 0 | 0xe0) => 0x15, // VK_LEFT
        (0x48, 0 | 0xe0) => 0x16, // VK_UP
        (0x4d, 0 | 0xe0) => 0x17, // VK_RIGHT
        (0x50, 0 | 0xe0) => 0x18, // VK_DOWN
        (0x52, 0 | 0xe0) => 0x1a, // VK_INSERT
        (0x53, 0 | 0xe0) => 0x1b, // VK_DELETE
        (0x3b..=0x44, _) => 0x20 + scan - 0x3b, // VK_F1..VK_F10
        // PrtSc (the keypad's * has its character).
        (0x37, 0 | 0xe0) => 0x19, // VK_PRINTSCRN
        (0x57, _) => 0x2a, // VK_F11
        (0x58, _) => 0x2b, // VK_F12
        // The shift and lock keys report themselves too (Windows programs
        // hear WM_KEYDOWN VK_CONTROL when Ctrl goes down alone).
        (0x2a | 0x36, _) => 0x09, // VK_SHIFT
        (0x1d, _) => 0x0a,        // VK_CTRL
        (0x38, _) => 0x0b,        // VK_ALT
        (0x3a, _) => 0x0e,        // VK_CAPSLOCK
        (0x45, _) => 0x1d,        // VK_NUMLOCK
        (0x46, _) => 0x1c,        // VK_SCRLLOCK
        _ => 0,
    }
}

/// Handle one raw event (with the PM lock held).
pub fn event(ev: &Input) {
    if matches!(ev.kind, EV_MOUSE | EV_KEY | EV_WHEEL) {
        st().last_input = crate::state::now();
    }
    match ev.kind {
        EV_MOUSE if ev.flags & 0xff != 0 && st().start_lock.is_some() => {
            // A click ends type-ahead: the keys typed before it first.
            release_start();
            mouse(Point::new(ev.a as i32, ev.b as i32), ev.flags as u8, (ev.flags >> 8) as u8, ev.time)
        }
        EV_MOUSE => mouse(Point::new(ev.a as i32, ev.b as i32), ev.flags as u8, (ev.flags >> 8) as u8, ev.time),
        EV_KEY => key(ev),
        EV_WHEEL => wheel(ev.a as i32, ev.b as i32, (ev.flags >> 8) as u8, ev.time),
        EV_BACKGROUND => crate::state::to_shadow(),
        EV_REPAINT => {
            crate::state::to_screen();
            let s = st();
            let all = s.desk.get(HWND_DESKTOP).map_or(gpi::Rect::default(), |w| w.rect());
            pointer::forget(s);
            s.desk.invalidate_screen(all);
            for w in s.desk.all_mut() {
                w.ghost = pmwin::Region::new();
            }
            pointer::draw(s);
        }
        EV_PROCEXIT => {
            if st().start_lock.as_ref().is_some_and(|l| l.pid == ev.a) {
                release_start();
            }
            crate::server::process_gone(ev.a)
        }
        EV_STARTED => lock_start(ev.a),
        EV_MODE => crate::display::mode_changed(),
        EV_POWER => {
            let frame = st().desk.pinned();
            let client = WinWindowFromID(frame, 0x8008);
            crate::msg::post(if client != 0 { client } else { frame }, WM_RS2_POWER, 0, 0);
        }
        EV_HOSTSIZE => crate::display::host_size(),
        _ => {}
    }
}

/// Rs2QueryIdleTime() (rs2-private): milliseconds since the last
/// keyboard or mouse input (the Workplace Shell's automatic lockup).
#[unsafe(no_mangle)]
pub extern "C" fn Rs2QueryIdleTime() -> u32 {
    let s = st();
    if s.last_input == 0 {
        s.last_input = crate::state::now();
    }
    crate::state::now().wrapping_sub(s.last_input)
}

/// In a virtual key passed to WinGetKeyState or Rs2WinGetAsyncKeyState
/// (rs2's own): the rest is a scan code. PM has no virtual keys for
/// letters and digits, Windows has.
const SCAN_KEY: u32 = 0x100;

/// The calling thread's state of a virtual key: as of the last message it
/// took (PM's synchronous state), that is before the oldest keyboard or
/// button message for it still in the queue; without one, as it is now. So Ctrl+N
/// typed while a program is busy still has Ctrl down when it reads the N.
/// A click's button is down for who handles its WM_BUTTON1DOWN (WPF asks).
/// Also whether such a message waits.
fn key_state(vk: u32) -> (u8, bool) {
    let s = st();
    // SCAN_KEY | scan: a key with no virtual key, by its scan code.
    let scan = vk & SCAN_KEY != 0;
    let live = if scan { s.phys.get((vk ^ SCAN_KEY) as usize).map(|k| k & 0x80) } else { s.keys.get(vk as usize).copied() };
    let Some(live) = live else { return (0, false) };
    let Some(queue) = s.queues.get(&s.my_queue()) else { return (live, false) };
    let (mut down, mut toggles) = (None, 0);
    for m in queue.msgs.iter().filter(|m| m.reserved & crate::hooks::QMSG_INPUT != 0) {
        // VK_BUTTON1..3 in their buttons' messages (down, up, double click).
        let up = match m.msg {
            WM_CHAR if if scan { m.mp1 >> 24 == vk ^ SCAN_KEY } else { m.mp2 >> 16 == vk } => m.mp1 & 0x40 != 0, // KC_KEYUP
            WM_BUTTON1DOWN..=WM_BUTTON3DBLCLK if (m.msg - WM_BUTTON1DOWN) / 3 + 1 == vk => (m.msg - WM_BUTTON1DOWN) % 3 == 1,
            _ => continue,
        };
        let repeat = m.msg == WM_CHAR && m.reserved & crate::hooks::QMSG_REPEAT != 0;
        down.get_or_insert(up || repeat);
        toggles ^= (!up && !repeat && !scan) as u8;
    }
    match down {
        None => (live, false),
        Some(d) => ((if d { 0x80 } else { 0 }) | (live ^ toggles) & 0x01, true),
    }
}

/// A key's state as WinGetKeyState returns it: 0x8000 (sign-extended, as
/// IBM's PMWIN has it) while it is down, | 1 when it is toggled.
fn state_word(k: u8) -> i32 {
    (if k & 0x80 != 0 { 0xffff_8000u32 as i32 } else { 0 }) | (k & 1) as i32
}

/// WinGetKeyState(hwndDesktop, vkey): the key's state as of the last
/// message the thread read.
#[unsafe(no_mangle)]
pub extern "C" fn WinGetKeyState(_desk: u32, vk: i32) -> i32 {
    state_word(key_state(vk as u32).0)
}

/// Rs2WinGetAsyncKeyState(vkey) (PMWIN 9042, rs2's own): the key's state
/// now, whatever the thread has read: 0x8000 while it is down, | 1 when it
/// was pressed since the last call asked about it (Windows'
/// GetAsyncKeyState). vkey may be SCAN_KEY | scan code.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinGetAsyncKeyState(vk: i32) -> i32 {
    if vk as u32 & SCAN_KEY != 0 {
        return WinGetPhysKeyState(0, vk ^ SCAN_KEY as i32);
    }
    let s = st();
    let Some(&k) = s.keys.get(vk as usize) else { return 0 };
    let since = core::mem::take(&mut s.pressed[vk as usize]);
    state_word(k & 0x80 | since as u8)
}

/// WinGetPhysKeyState(hwndDesktop, scan): the key with that scan code as
/// the keyboard has it now: 0x8000 (sign-extended) while it is down, | 1
/// when it was pressed since the last call asked about it.
#[unsafe(no_mangle)]
pub extern "C" fn WinGetPhysKeyState(_desk: u32, scan: i32) -> i32 {
    let Some(k) = st().phys.get_mut(scan as usize) else { return 0 };
    let r = (if *k & 0x80 != 0 { 0xffff_8000u32 as i32 } else { 0 }) | (*k & 1) as i32;
    *k &= 0x80;
    r
}

/// WinSetKeyboardStateTable(hwndDesktop, pKeyStateTable, fSet): the 256
/// virtual key states (0x80 down, 0x01 toggled) set from the table or
/// copied into it. A key with messages not read yet isn't set: its state
/// now comes from them (a table read and set back would leave it down).
#[unsafe(no_mangle)]
pub extern "C" fn WinSetKeyboardStateTable(_desk: u32, table: *mut u8, set: u32) -> u32 {
    if table.is_null() {
        return 0;
    }
    for vk in 0..256 {
        let (k, waits) = key_state(vk as u32);
        unsafe {
            if set == 0 {
                *table.add(vk) = k;
            } else if !waits {
                st().keys[vk] = *table.add(vk);
            }
        }
    }
    1
}

/// SV_DBLCLKTIME in milliseconds.
fn dbl_time() -> u32 {
    crate::misc::WinQuerySysValue(1, 1) as u32
}

// ---- Type-ahead (SV_LOCKSTARTINPUT, the System object's Input page) ----
//
// IBM's PM (PMMERGE's LockStartInput) stops taking input off the system
// queue when the session manager starts a session in the foreground, and
// takes it again when the started program first reads its new message
// queue, so what was typed while it started goes to its window instead of
// the one that had the focus. rs2 holds the keys the same way (the
// pointer keeps moving): they go on, in order, when the focus goes into a
// top-level window that was not there before (a PM program's or the
// session's VIO window), when the started process first reads a message queue it
// created, when it ends, on a mouse click, on Ctrl+Esc, or after
// START_LOCK_MS.

const SV_LOCKSTARTINPUT: i32 = 98;
const START_LOCK_MS: u32 = 15_000;

pub struct StartLock {
    /// The started process.
    pub pid: u32,
    pub since: u32,
    /// The top-level windows there were when it started.
    pub known: alloc::vec::Vec<u32>,
    pub held: alloc::collections::VecDeque<Input>,
}

/// EV_STARTED: hold the keys for the started program if type-ahead is on.
fn lock_start(pid: u32) {
    let s = st();
    if s.sysvals.get(&SV_LOCKSTARTINPUT).is_none_or(|&v| v == 0) {
        return;
    }
    // It may already be reading its queue (it ran before this event).
    if s.queues.values().any(|q| q.pid == pid && q.read) {
        return;
    }
    // A program started while another one was starting: the keys held
    // so far stay held for the new one.
    let held = s.start_lock.take().map(|l| l.held).unwrap_or_default();
    let known = s.desk.get(HWND_DESKTOP).map_or(alloc::vec::Vec::new(), |w| w.children.clone());
    s.start_lock = Some(StartLock { pid, since: crate::state::now(), known, held });
}

/// Hold the key while a started program comes up; false: pass it on.
fn hold(ev: &Input) -> bool {
    let Some(l) = st().start_lock.as_mut() else { return false };
    let scan = (ev.a >> 8) & 0xff;
    let ctrl_esc = scan == 0x01 && ev.flags & 0x4 != 0;
    if ctrl_esc || crate::state::now().wrapping_sub(l.since) > START_LOCK_MS {
        release_start();
        return false;
    }
    l.held.push_back(*ev);
    true
}

/// The started program is up (or gave up): the held keys go to the
/// window that has the focus now.
pub fn release_start() {
    let Some(l) = st().start_lock.take() else { return };
    for e in l.held {
        key_now(&e);
    }
}

/// A window took the focus: one in a new top-level window ends
/// type-ahead.
pub fn start_activated(top: u32) {
    if st().start_lock.as_ref().is_some_and(|l| !l.known.contains(&top)) {
        release_start();
    }
}

/// The calling thread reads its message queue: the started program's
/// first read is IBM's release; any read checks the time-out too, for
/// keys held with nothing coming to release them.
pub fn start_queue_read(q: u32) {
    let s = st();
    let Some(queue) = s.queues.get_mut(&q) else { return };
    let first = !core::mem::replace(&mut queue.read, true);
    let pid = queue.pid;
    let Some(l) = s.start_lock.as_ref() else { return };
    if (first && l.pid == pid) || crate::state::now().wrapping_sub(l.since) > START_LOCK_MS {
        release_start();
    }
}
