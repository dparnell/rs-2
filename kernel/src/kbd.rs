//! Keyboard: scancode set 1 to OS/2 key events.
//!
//! The PS/2 controller delivers set-1 scancodes on IRQ 1; USB keyboards
//! (`drivers::hid`) translate their reports into the same scancodes and
//! feed them through [`key`], so shift state and key translation live
//! here only. Character assignment follows the selected national layout
//! ([`layout`]).

pub mod layout;
mod layouts;

use alloc::collections::{BTreeMap, VecDeque};

use crate::arch::idt::TrapFrame;
use crate::arch::inb;
use crate::sync::SpinLock;
use crate::task::WaitQueue;

/// `KBDKEYINFO` without the status byte bookkeeping.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyInfo {
    pub ch: u8,
    pub scan: u8,
    /// `fbStatus`: 0x40 = final character, 0x02 = extended (0xE0) key.
    pub status: u8,
    pub shift: u16,
    pub time: u32,
}

pub mod shift {
    pub const RIGHTSHIFT: u16 = 0x0001;
    pub const LEFTSHIFT: u16 = 0x0002;
    pub const CONTROL: u16 = 0x0004;
    pub const ALT: u16 = 0x0008;
    pub const SCROLLLOCK_ON: u16 = 0x0010;
    pub const NUMLOCK_ON: u16 = 0x0020;
    pub const CAPSLOCK_ON: u16 = 0x0040;
    pub const INSERT_ON: u16 = 0x0080;
    pub const LEFTCONTROL: u16 = 0x0100;
    pub const LEFTALT: u16 = 0x0200;
    pub const RIGHTCONTROL: u16 = 0x0400;
    pub const RIGHTALT: u16 = 0x0800;
}

struct State {
    /// Key events by session.
    queues: BTreeMap<u32, VecDeque<KeyInfo>>,
    shift: u16,
    /// A second character produced by the last key (a dead key that did
    /// not combine).
    extra: Option<KeyInfo>,
    /// A Ctrl key went down with no other key since (1 left, 2 right):
    /// released so, it selects a layout group (layout.rs).
    ctrl_tap: u8,
}

static STATE: SpinLock<State> = SpinLock::new(State { queues: BTreeMap::new(), shift: 0, extra: None, ctrl_tap: 0 });
static WAITERS: WaitQueue = WaitQueue::new();

// Keys outside the layout tables (Esc, Backspace, Tab, Enter, keypad *,
// Space): scancode set 1, unshifted and shifted. The rest is the US layout
// used when a key is not in the layout.
const NORMAL: &[u8; 0x3a] = b"\x00\x1b1234567890-=\x08\tqwertyuiop[]\r\x00asdfghjkl;'`\x00\\zxcvbnm,./\x00*\x00 ";
const SHIFTED: &[u8; 0x3a] = b"\x00\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\r\x00ASDFGHJKL:\"~\x00|ZXCVBNM<>?\x00*\x00 ";

pub fn init() {
    // Drain anything pending, then take IRQ 1. Without a keyboard
    // controller (most machines since about 2015, the Surface Pro 4) port
    // 64h reads FFh: its "output full" bit never clears.
    unsafe {
        if inb(0x64) == 0xff {
            crate::println!("kbd: no PS/2 controller");
            return;
        }
        for _ in 0..64 {
            if inb(0x64) & 1 == 0 {
                break;
            }
            inb(0x60);
        }
    }
    crate::irq::register(1, irq);
}

/// Keys pressed and released since boot (`bootdiag`: their number only).
pub static EVENTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The PS/2 keyboard's E0 prefix: only its interrupt handler uses it
/// (USB and virtio keyboards pass whole keys to [`key`]), so a prefix
/// from one keyboard never extends a key from another.
static PS2_E0: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn irq(_f: &mut TrapFrame) {
    use core::sync::atomic::Ordering;
    let sc = unsafe { inb(0x60) };
    if crate::conkbd::raw_byte(sc) {
        return;
    }
    if sc == 0xe0 {
        PS2_E0.store(true, Ordering::Relaxed);
        return;
    }
    key(sc, PS2_E0.swap(false, Ordering::Relaxed));
}

/// One key went down or up: a set-1 scan code (bit 7 for a release) and
/// `ext` for an E0-prefixed key. Each keyboard source keeps its own
/// prefix; the shift and lock state changes under `STATE` in one piece,
/// so keys from several keyboards (or CPUs) at once cannot tear it. Safe
/// to call from interrupt context (the PS/2 IRQ, the USB poll in the
/// timer tick, a module input device such as VIOINPUT.KMD).
pub fn key(sc: u8, ext: bool) {
    EVENTS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let (ev, extra, before, after) = {
        let mut s = STATE.lock();
        let before = s.shift;
        let ev = translate(&mut s, sc, ext);
        let after = shift_after(s.shift, sc, ext, ev.as_ref());
        s.shift = after;
        let extra = s.extra.take();
        (ev, extra, before, after)
    };
    let with_shift = |k: Option<KeyInfo>| {
        k.map(|mut k| {
            k.shift = after;
            k
        })
    };
    crate::conkbd::key_event(sc, ext, before, after, with_shift(ev));
    // A dead key that did not combine also yields the following character.
    if extra.is_some() {
        crate::conkbd::key_event(sc, ext, after, after, with_shift(extra));
    }
}

/// The shift state after a key, with the bits [`translate`] does not
/// keep: the lock keys and SysRq held down (0x1000..0x8000) and Insert.
fn shift_after(cur: u16, sc: u8, ext: bool, ev: Option<&KeyInfo>) -> u16 {
    let code = sc & 0x7f;
    let release = sc & 0x80 != 0;
    let held_bit = match (code, ext) {
        (0x46, false) => 0x1000,
        (0x45, false) => 0x2000,
        (0x3a, false) => 0x4000,
        (0x54, false) => 0x8000,
        _ => 0,
    };
    let mut held = cur & 0xf000;
    if held_bit != 0 {
        held = if release { held & !held_bit } else { held | held_bit };
    }
    let mut after = cur;
    if let Some(k) = ev {
        let ins = code == 0x52 && (ext || after & shift::NUMLOCK_ON == 0 || after & (shift::LEFTSHIFT | shift::RIGHTSHIFT) != 0);
        if ins && k.shift & shift::ALT == 0 {
            after ^= shift::INSERT_ON;
        }
    }
    (after & 0x0fff) | held
}

/// Queue a key event for session `sid` (after hot keys and monitors).
pub fn push(sid: u32, k: KeyInfo) {
    STATE.lock().queues.entry(sid).or_default().push_back(k);
    WAITERS.wake_all();
}

/// The key as a program reads it: with Shift, Ctrl and Alt the function
/// keys and the cursor pad have scan codes of their own, Alt gives no
/// character, and Ctrl gives some other keys a control character. None: a
/// key that gives nothing. (The codes are Warp 4.52's.)
pub fn program_key(mut k: KeyInfo) -> Option<KeyInfo> {
    let ctrl = k.shift & shift::CONTROL != 0;
    let alt = k.shift & shift::ALT != 0;
    let shifted = k.shift & (shift::LEFTSHIFT | shift::RIGHTSHIFT) != 0;
    let grey = k.status & 0x02 != 0 && k.ch == 0xe0;
    let by = |plain: u8, s: u8, c: u8, a: u8| if alt { a } else if ctrl { c } else if shifted { s } else { plain };
    match k.scan {
        0x3b..=0x44 if k.ch == 0 || grey => k.scan = k.scan - 0x3b + by(0x3b, 0x54, 0x5e, 0x68),
        0x57 | 0x58 if k.ch == 0 || grey => k.scan = k.scan - 0x57 + by(0x85, 0x87, 0x89, 0x8b),
        0x47..=0x53 if (k.ch == 0 || grey) && ctrl && !alt => {
            k.scan = match k.scan {
                0x47 => 0x77,
                0x48 => 0x8d,
                0x49 => 0x84,
                0x4a => 0x8e,
                0x4b => 0x73,
                0x4c => 0x8f,
                0x4d => 0x74,
                0x4e => 0x90,
                0x4f => 0x75,
                0x50 => 0x91,
                0x51 => 0x76,
                0x52 => 0x92,
                _ => 0x93,
            }
        }
        // (Alt with the numeric pad types a character's number)
        0x47..=0x53 if grey && alt => {
            k.scan += 0x50;
            k.ch = 0;
        }
        // Alt+1 .. Alt+=
        0x02..=0x0d if alt && !ctrl && k.ch == 0 => k.scan += 0x76,
        0x0f if ctrl && !alt => (k.ch, k.scan) = (0, 0x94),
        0x0f if shifted && !alt => k.ch = 0,
        // Ctrl with a key that is no letter (and no AltGr character).
        0x02..=0x0d | 0x0e | 0x1a | 0x1b | 0x1c | 0x2b | 0x35 if ctrl && !alt && (k.ch >= 0x20 || matches!(k.ch, 0 | 8 | 13)) => {
            k.ch = match k.scan {
                0x03 => 0,
                0x07 => 0x1e,
                0x0c => 0x1f,
                0x0e => 0x7f,
                0x1a => 0x1b,
                0x1b => 0x1d,
                0x1c => 0x0a,
                0x2b => 0x1c,
                _ => return None,
            }
        }
        _ if k.ch == 0 => {}
        _ => return Some(k),
    }
    if k.ch == 0 {
        k.status |= 0x02;
    } else if !grey {
        k.status &= !0x02;
    }
    Some(k)
}

/// Put a key event back at the front of the queue of session `sid`.
pub fn unget(sid: u32, k: KeyInfo) {
    STATE.lock().queues.entry(sid).or_default().push_front(k);
    WAITERS.wake_all();
}

/// Translate a scan code in a given shift state without side effects
/// (KbdXlate); `ext` for E0-prefixed keys.
pub fn xlate(scan: u8, shift: u16, ext: bool) -> Option<KeyInfo> {
    let mut s = State { queues: BTreeMap::new(), shift, extra: None, ctrl_tap: 0 };
    translate(&mut s, scan & 0x7f, ext)
}

/// Set the shift and lock state (KbdSetStatus, KBD_SETSHIFTSTATE).
pub fn set_shift_state(v: u16) {
    STATE.lock().shift = v;
}

fn translate(s: &mut State, sc: u8, ext: bool) -> Option<KeyInfo> {
    use shift::*;
    let release = sc & 0x80 != 0;
    let code = sc & 0x7f;
    // Modifier keys.
    let m = match (code, ext) {
        (0x2a, false) => LEFTSHIFT,
        (0x36, false) => RIGHTSHIFT,
        (0x1d, false) => LEFTCONTROL | CONTROL,
        (0x1d, true) => RIGHTCONTROL | CONTROL,
        (0x38, false) => LEFTALT | ALT,
        (0x38, true) => RIGHTALT | ALT,
        _ => 0,
    };
    // Left or Right Ctrl pressed and released alone: the Latin or the
    // national group of a two-group layout.
    if code == 0x1d {
        let side = if ext { 2 } else { 1 };
        if !release {
            s.ctrl_tap = if s.shift & (CONTROL | ALT | LEFTSHIFT | RIGHTSHIFT) == 0 { side } else { 0 };
        } else if s.ctrl_tap == side {
            s.ctrl_tap = 0;
            layout::select_group(side == 2);
        }
    } else if !release {
        s.ctrl_tap = 0;
    }
    if m != 0 {
        if release {
            s.shift &= !m;
            // Keep the combined bit while the other side is still down.
            if s.shift & (LEFTCONTROL | RIGHTCONTROL) != 0 {
                s.shift |= CONTROL;
            }
            if s.shift & (LEFTALT | RIGHTALT) != 0 {
                s.shift |= ALT;
            }
        } else {
            s.shift |= m;
        }
        return None;
    }
    if release {
        return None;
    }
    match (code, ext) {
        (0x3a, false) => {
            s.shift ^= CAPSLOCK_ON;
            return None;
        }
        (0x45, false) => {
            s.shift ^= NUMLOCK_ON;
            return None;
        }
        (0x46, false) => {
            s.shift ^= SCROLLLOCK_ON;
            return None;
        }
        _ => {}
    }
    let time = crate::irq::uptime_ms() as u32;
    let shifted = s.shift & (LEFTSHIFT | RIGHTSHIFT) != 0;
    let mut k = KeyInfo { ch: 0, scan: code, status: 0x40, shift: s.shift, time };
    if ext {
        // Grey cursor-pad keys report 0xE0 as the character.
        k.ch = match code {
            0x1c => b'\r',
            0x35 => b'/',
            _ => 0xe0,
        };
        k.status |= 0x02;
        return Some(k);
    }
    match layout::key(code, s.shift) {
        layout::Key::Other => {}
        layout::Key::Nothing => return None,
        layout::Key::Chars(ch, second) => {
            k.ch = ch;
            if let Some(b) = second {
                s.extra = Some(KeyInfo { ch: b, ..k });
            }
            return Some(k);
        }
    }
    if (code as usize) < NORMAL.len() {
        let mut c = if shifted { SHIFTED[code as usize] } else { NORMAL[code as usize] };
        if s.shift & CAPSLOCK_ON != 0 && c.is_ascii_alphabetic() {
            c ^= 0x20;
        }
        if s.shift & CONTROL != 0 && c.is_ascii_alphabetic() {
            c &= 0x1f;
        }
        if s.shift & ALT != 0 && c != 0 {
            // Alt+key: character 0, scan code identifies the key.
            c = 0;
        }
        k.ch = c;
        if c == 0 {
            // Alt+key: an extended code (KBDTRF_EXTENDED_CODE).
            k.status |= 0x02;
        }
        return Some(k);
    }
    // Keypad with NumLock, function keys and the rest: scan code only.
    if (0x47..=0x53).contains(&code) && s.shift & NUMLOCK_ON != 0 && !shifted {
        const PAD: &[u8; 13] = b"789-456+1230.";
        k.ch = if code == 0x53 { layout::keypad_decimal() } else { PAD[(code - 0x47) as usize] };
    }
    if k.ch == 0 {
        // Function keys and the cursor pad: character 0 with the scan
        // code, flagged as an extended code (REXXUTIL's SysGetKey returns
        // such keys as two characters on that flag).
        k.status |= 0x02;
    }
    Some(k)
}

fn pending(sid: u32) -> bool {
    STATE.lock().queues.get(&sid).is_some_and(|q| !q.is_empty())
}

/// Next key event for the calling thread's session, waiting if `wait`.
pub fn get_key(wait: bool) -> Option<KeyInfo> {
    get_key_from(crate::session::io_session(), wait)
}

/// Next key event of session `sid`, waiting if `wait`.
pub fn get_key_from(sid: u32, wait: bool) -> Option<KeyInfo> {
    loop {
        if let Some(k) = STATE.lock().queues.get_mut(&sid).and_then(|q| q.pop_front()) {
            return Some(k);
        }
        if !wait {
            return None;
        }
        if !WAITERS.wait_until(None, || pending(sid)) {
            // Interrupted by a signal or termination.
            return None;
        }
    }
}

pub fn peek_key() -> Option<KeyInfo> {
    let sid = crate::session::io_session();
    STATE.lock().queues.get(&sid).and_then(|q| q.front().copied())
}

pub fn flush() {
    let sid = crate::session::io_session();
    STATE.lock().queues.remove(&sid);
    crate::conkbd::flush(sid);
}

/// A session ended.
pub fn drop_queue(sid: u32) {
    STATE.lock().queues.remove(&sid);
}

pub fn shift_state() -> u16 {
    STATE.lock().shift
}

/// The shift state, or 0 if the keyboard state is busy (for interrupt
/// handlers).
pub fn shift_state_now() -> u16 {
    STATE.try_lock().map_or(0, |s| s.shift)
}
