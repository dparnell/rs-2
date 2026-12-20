//! The console keyboard: what happens to a key after `kbd` translated it.
//!
//! * session hot keys (Ctrl+Esc, Alt+Esc) and the window list;
//! * the LEDs and typematic rate of a PS/2 keyboard (USB keyboards follow
//!   the lock state in `drivers::xhci`);
//! * keyboard monitors (DosMonReg on KBD$) see every make and break;
//! * the session's input mode: in ASCII (cooked) mode Ctrl+C raises a
//!   signal and Ctrl+S suspends screen output until the next key; in
//!   binary mode they are ordinary characters. Ctrl+Break always signals;
//! * the line editor used by KbdStringIn and cooked DosRead from CON.
//!
//! Each session has a default logical keyboard (handle 0) and those made
//! with KbdOpen; each has its own KBDINFO. The physical keyboard (the key
//! queue) is shared; KbdGetFocus binds it to one logical keyboard.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

/// The event semaphore RESCUE.EXE waits on for Ctrl+Alt+W.
const RESCUE_SEM: &str = "\\SEM32\\RS2\\RESCUE";

use crate::arch::{inb, outb};
use crate::kbd::{self, shift, KeyInfo};
use crate::sync::SpinLock;
use crate::task::WaitQueue;

/// KBDINFO.fsMask.
pub mod mask {
    pub const ECHO_ON: u16 = 0x0001;
    pub const ECHO_OFF: u16 = 0x0002;
    pub const BINARY: u16 = 0x0004;
    pub const ASCII: u16 = 0x0008;
    pub const MODIFY_STATE: u16 = 0x0010;
    pub const MODIFY_INTERIM: u16 = 0x0020;
    pub const MODIFY_TURNAROUND: u16 = 0x0040;
    pub const TWO_BYTE_TURNAROUND: u16 = 0x0080;
    pub const SHIFT_REPORT: u16 = 0x0100;
}

/// KBDINFO of a logical keyboard (fsState is the shared shift state).
#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub mask: u16,
    pub turnaround: u16,
    pub interim: u16,
}

const DEFAULT_INFO: Info = Info { mask: mask::ECHO_ON | mask::ASCII, turnaround: 0x0d, interim: 0 };

struct Sess {
    /// Logical keyboards: handle 0 is the default one.
    kbds: Vec<(u16, u32, Info)>,
    /// Logical keyboard with the focus.
    focus: Option<u16>,
    /// Screen output suspended by Ctrl+S.
    paused: bool,
    /// The previous input line (F1/F3 recall).
    template: Vec<u8>,
    /// Lines read from CON (DosRead) with echo on, oldest first: Up and
    /// Down bring them back.
    history: VecDeque<Vec<u8>>,
    insert: bool,
    /// Rest of an edited CON line not yet consumed by DosRead.
    cooked: VecDeque<u8>,
    /// Keyboard code page (KbdSetCp).
    pub codepage: u16,
}

impl Sess {
    fn new() -> Sess {
        Sess {
            kbds: alloc::vec![(0, 0, DEFAULT_INFO)],
            focus: None,
            paused: false,
            template: Vec::new(),
            history: VecDeque::new(),
            insert: false,
            cooked: VecDeque::new(),
            codepage: 0,
        }
    }

    /// The KBDINFO that governs the physical keyboard.
    fn active(&self) -> Info {
        let h = self.focus.unwrap_or(0);
        self.kbds.iter().find(|k| k.0 == h).or(self.kbds.first()).map_or(DEFAULT_INFO, |k| k.2)
    }
}

static SESS: SpinLock<BTreeMap<u32, Sess>> = SpinLock::new(BTreeMap::new());
static RESUME: WaitQueue = WaitQueue::new();
static FOCUS: WaitQueue = WaitQueue::new();
static NEXT_HANDLE: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(1);

fn with<R>(sid: u32, f: impl FnOnce(&mut Sess) -> R) -> R {
    let mut g = SESS.lock();
    f(g.entry(sid).or_insert_with(Sess::new))
}

pub const ERROR_KBD_INVALID_HANDLE: u32 = 439;
pub const ERROR_KBD_FOCUS_REQUIRED: u32 = 445;
pub const ERROR_KBD_FOCUS_ALREADY_ACTIVE: u32 = 446;

/// KBDINFO of logical keyboard `h` of session `sid`.
pub fn info(sid: u32, h: u16) -> Result<Info, u32> {
    with(sid, |s| s.kbds.iter().find(|k| k.0 == h).map(|k| k.2).ok_or(ERROR_KBD_INVALID_HANDLE))
}

/// Change a keyboard handle's settings in place (one critical section:
/// another thread's change in between is not lost).
pub fn modify_info(sid: u32, h: u16, f: impl FnOnce(&mut Info)) -> Result<(), u32> {
    with(sid, |s| match s.kbds.iter_mut().find(|k| k.0 == h) {
        Some(k) => {
            f(&mut k.2);
            Ok(())
        }
        None => Err(ERROR_KBD_INVALID_HANDLE),
    })
}

pub fn set_info(sid: u32, h: u16, i: Info) -> Result<(), u32> {
    with(sid, |s| match s.kbds.iter_mut().find(|k| k.0 == h) {
        Some(k) => {
            k.2 = i;
            Ok(())
        }
        None => Err(ERROR_KBD_INVALID_HANDLE),
    })
}

/// The input mode of the session's active logical keyboard.
pub fn binary(sid: u32) -> bool {
    with(sid, |s| s.active().mask & mask::BINARY != 0)
}

/// KbdOpen: a new logical keyboard for process `pid`.
pub fn open(sid: u32, pid: u32) -> u16 {
    let h = NEXT_HANDLE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    with(sid, |s| s.kbds.push((h, pid, DEFAULT_INFO)));
    h
}

pub fn close(sid: u32, h: u16) -> Result<(), u32> {
    if h == 0 {
        return Ok(());
    }
    let r = with(sid, |s| {
        let n = s.kbds.len();
        s.kbds.retain(|k| k.0 != h);
        if s.focus == Some(h) {
            s.focus = None;
        }
        if s.kbds.len() == n { Err(ERROR_KBD_INVALID_HANDLE) } else { Ok(()) }
    });
    FOCUS.wake_all();
    r
}

/// Whether logical keyboard `h` may read keys (it has the focus, or nobody
/// has it and it is the default keyboard).
pub fn may_read(sid: u32, h: u16) -> Result<(), u32> {
    with(sid, |s| {
        if !s.kbds.iter().any(|k| k.0 == h) {
            return Err(ERROR_KBD_INVALID_HANDLE);
        }
        match s.focus {
            Some(f) if f == h => Ok(()),
            None if h == 0 => Ok(()),
            _ => Err(ERROR_KBD_FOCUS_REQUIRED),
        }
    })
}

/// KbdGetFocus(fWait, hkbd).
pub fn get_focus(sid: u32, h: u16, wait: bool) -> Result<(), u32> {
    loop {
        let r = with(sid, |s| {
            if !s.kbds.iter().any(|k| k.0 == h) {
                return Some(Err(ERROR_KBD_INVALID_HANDLE));
            }
            match s.focus {
                None => {
                    s.focus = Some(h);
                    Some(Ok(()))
                }
                Some(f) if f == h => Some(Ok(())),
                Some(_) if !wait => Some(Err(ERROR_KBD_FOCUS_ALREADY_ACTIVE)),
                Some(_) => None,
            }
        });
        if let Some(r) = r {
            return r;
        }
        if !FOCUS.wait_until(None, || with(sid, |s| s.focus.is_none())) {
            return Err(crate::api::err::INTERRUPT);
        }
    }
}

pub fn free_focus(sid: u32, h: u16) -> Result<(), u32> {
    let r = with(sid, |s| {
        if s.focus == Some(h) || (h == 0 && s.focus.is_some()) {
            s.focus = None;
            Ok(())
        } else if s.kbds.iter().any(|k| k.0 == h) {
            Ok(())
        } else {
            Err(ERROR_KBD_INVALID_HANDLE)
        }
    });
    FOCUS.wake_all();
    r
}

pub fn codepage(sid: u32) -> u16 {
    with(sid, |s| s.codepage)
}

pub fn set_codepage(sid: u32, cp: u16) {
    with(sid, |s| s.codepage = cp);
}

/// A session ended.
pub fn drop_session(sid: u32) {
    SESS.lock().remove(&sid);
    RESUME.wake_all();
}

/// A process ended: its logical keyboards go.
pub fn process_ended(pid: u32) {
    for s in SESS.lock().values_mut() {
        let gone: Vec<u16> = s.kbds.iter().filter(|k| k.0 != 0 && k.1 == pid).map(|k| k.0).collect();
        s.kbds.retain(|k| k.0 == 0 || k.1 != pid);
        if s.focus.is_some_and(|f| gone.contains(&f)) {
            s.focus = None;
        }
    }
    FOCUS.wake_all();
}

/// KbdFlushBuffer: also drops a partly consumed CON line.
pub fn flush(sid: u32) {
    with(sid, |s| s.cooked.clear());
}

// ---- PS/2 keyboard commands (LEDs, typematic rate) ----

struct Ps2 {
    queue: VecDeque<u8>,
    /// A byte was sent and its ACK not seen yet (since tick).
    waiting: Option<u64>,
    leds: u8,
}

static PS2: SpinLock<Ps2> = SpinLock::new(Ps2 { queue: VecDeque::new(), waiting: None, leds: 0 });

fn ps2_present() -> bool {
    unsafe { inb(0x64) != 0xff }
}

fn ps2_write(b: u8) {
    unsafe {
        let mut spins = 0;
        while inb(0x64) & 2 != 0 && spins < 100_000 {
            spins += 1;
        }
        outb(0x60, b);
    }
}

fn ps2_next(p: &mut Ps2) {
    match p.queue.pop_front() {
        Some(b) => {
            ps2_write(b);
            p.waiting = Some(crate::irq::ticks());
        }
        None => p.waiting = None,
    }
}

/// Send command bytes to the keyboard, one per acknowledgement.
fn ps2_send(bytes: &[u8]) {
    if !ps2_present() {
        return;
    }
    let mut p = PS2.lock();
    p.queue.extend(bytes);
    // A keyboard that never answered must not block later commands.
    if p.waiting.is_some_and(|t| crate::irq::ticks() > t + 100) {
        p.waiting = None;
    }
    if p.waiting.is_none() {
        ps2_next(&mut p);
    }
}

/// Bytes from the PS/2 keyboard that answer our commands (ACK, resend).
/// Returns true if consumed.
pub fn raw_byte(b: u8) -> bool {
    if b != 0xfa && b != 0xfe {
        return false;
    }
    let mut p = PS2.lock();
    if p.waiting.is_none() {
        return false;
    }
    ps2_next(&mut p);
    true
}

/// Set the PS/2 typematic rate: `delay_ms` before repeating, then `cps`
/// characters per second. USB keyboards repeat in software at the same
/// rate.
pub fn set_typematic(delay_ms: u32, cps: u32) {
    // Delay 250/500/750/1000 ms; rate code 0 = 30 cps .. 31 = 2 cps.
    let d = (delay_ms.clamp(250, 1000) / 250 - 1) as u8;
    let cps = cps.clamp(2, 30);
    const RATES: [u32; 32] = [300, 267, 240, 218, 200, 185, 171, 160, 150, 133, 120, 109, 100, 92, 86, 80, 75, 67, 60, 55, 50, 46, 43, 40, 37, 33, 30, 27, 25, 23, 21, 20];
    let r = RATES.iter().position(|&x| x <= cps * 10).unwrap_or(31) as u8;
    ps2_send(&[0xf3, d << 5 | r]);
    crate::drivers::hid::set_typematic(delay_ms.clamp(250, 1000) as u64, (1000 / cps) as u64);
}

/// Set the shift and lock state (KbdSetStatus, KBD_SETSHIFTSTATE) and
/// show it on the LEDs.
pub fn set_shift(v: u16) {
    kbd::set_shift_state(v);
    update_leds();
}

/// Show the lock state on the PS/2 keyboard's LEDs. The state is read
/// with the port locked, so of two CPUs changing it the later one's
/// LEDs are what stays lit.
fn update_leds() {
    let leds = {
        let mut p = PS2.lock();
        let state = kbd::shift_state();
        let leds = ((state & shift::SCROLLLOCK_ON != 0) as u8) | ((state & shift::NUMLOCK_ON != 0) as u8) << 1 | ((state & shift::CAPSLOCK_ON != 0) as u8) << 2;
        if p.leds == leds {
            return;
        }
        p.leds = leds;
        leds
    };
    ps2_send(&[0xed, leds]);
}

// ---- Key events ----

/// Monitor packet device flags (KEYPACKET.ddflags).
pub mod dd {
    pub const SHIFT_KEY: u16 = 0x0007;
    pub const BREAK: u16 = 0x0040;
    pub const SECONDARY: u16 = 0x0080;
}

/// One key was translated (`kbd::key`): `ext` for an E0-prefixed key,
/// `before`/`after` the shift state around it (already stored), `ev` the
/// key event it produced (None for breaks, shift and lock keys).
pub fn key_event(sc: u8, ext: bool, before: u16, after: u16, ev: Option<KeyInfo>) {
    if (before ^ after) & (shift::SCROLLLOCK_ON | shift::NUMLOCK_ON | shift::CAPSLOCK_ON) != 0 {
        update_leds();
    }
    if let Some(k) = &ev {
        let ctrl = k.shift & shift::CONTROL != 0;
        let alt = k.shift & shift::ALT != 0;
        // Ctrl+Alt+F12: thread dump on the serial port (debug.rs).
        if k.scan == 0x58 && ctrl && alt {
            crate::debug::dump_threads();
            return;
        }
        // Ctrl+Alt+W: the rescue screen (OS2\RESCUE.EXE waits on its
        // semaphore), whatever the foreground is doing.
        if k.scan == 0x11 && ctrl && alt && crate::api::sem::post_named(RESCUE_SEM) {
            return;
        }
    }
    dispatch_key(sc, ext, before, after, ev, false);
}

/// Whether `k` may be a session hot key (Ctrl+Esc, Alt+Esc, Alt+Home):
/// those switch sessions, which is the session thread's work.
fn maybe_hot(k: &KeyInfo) -> bool {
    let ctrl = k.shift & shift::CONTROL != 0;
    let alt = k.shift & shift::ALT != 0;
    (k.scan == 0x01 && (ctrl || alt)) || is_alt_home(k)
}

/// The rest of a key event, in interrupt context (`thread` false) or on
/// the session thread. Hot keys, and every key while the session thread
/// has work queued or the window list is open, go to the session thread,
/// which runs this again in thread context: keys stay in order.
pub fn dispatch_key(sc: u8, ext: bool, before: u16, after: u16, ev: Option<KeyInfo>, thread: bool) {
    let code = sc & 0x7f;
    let release = sc & 0x80 != 0;
    if !thread && (crate::session::keys_deferred() || ev.as_ref().is_some_and(maybe_hot)) {
        crate::session::post(crate::session::Work::Key { sc, ext, before, after, ev });
        return;
    }
    let sid = crate::session::input_session();
    // Session hot keys (thread context only, see above).
    if let Some(k) = ev.as_ref().filter(|_| thread) {
        let ctrl = k.shift & shift::CONTROL != 0;
        let alt = k.shift & shift::ALT != 0;
        // In the PM session Ctrl+Esc is PM's (its window list).
        let pm_list = ctrl && sid == crate::session::pm_session() && sid != 0;
        if k.scan == 0x01 && (ctrl || alt) && !crate::session::popup_active() && !pm_list {
            if ctrl {
                crate::session::toggle_list();
            } else {
                crate::session::select_next();
            }
            return;
        }
        if crate::session::list_key(k) {
            return;
        }
        // Alt+Home: a windowable session on the full screen goes back
        // into its window.
        if is_alt_home(k) && !crate::session::popup_active() && crate::session::set_windowed(sid, true) {
            return;
        }
    }
    // DOS sessions read the keyboard as scan codes.
    if crate::vdm::key(sid, sc, ext, ev.map_or(0, |k| k.ch)) {
        return;
    }
    if sid == crate::session::pm_session() && sid != 0 {
        match &ev {
            Some(k) => crate::display::key(k, false),
            // Releases reach PM too (Alt's ends Alt+Tab switching, in
            // PMWIN's access.rs), and so do the shift and lock keys going
            // down: PM reports them as VK_SHIFT, VK_CTRL, VK_ALT...
            // (Windows programs hear WM_KEYDOWN VK_CONTROL).
            None if release || is_shift_key(code, ext) || (!ext && matches!(code, 0x3a | 0x45 | 0x46)) => {
                let k = KeyInfo { ch: 0, scan: code, status: if ext { 0x02 } else { 0 }, shift: after, time: crate::irq::uptime_ms() as u32 };
                crate::display::key(&k, release);
            }
            None => {}
        }
        return;
    }
    // Monitors see every make and break, with the raw scan code.
    let ev = match ev {
        Some(k) => match kbd::program_key(k) {
            None => return,
            k => k,
        },
        None => None,
    };
    let (k, flags) = match ev {
        Some(k) => (k, if ext { dd::SECONDARY } else { 0 }),
        None => {
            let k = KeyInfo { ch: 0, scan: code, status: if before != after { 0x01 } else { 0 }, shift: after, time: crate::irq::uptime_ms() as u32 };
            let mut f = if release { dd::BREAK } else { 0 } | if ext { dd::SECONDARY } else { 0 };
            if is_shift_key(code, ext) || before != after {
                f |= dd::SHIFT_KEY;
            }
            (k, f)
        }
    };
    let packet = crate::monitor::key_packet(sc, &k, flags);
    if crate::monitor::input(crate::monitor::Dev::Kbd, sid, &packet) {
        return;
    }
    deliver_key(sid, k, flags);
}

fn is_alt_home(k: &KeyInfo) -> bool {
    k.scan == 0x47 && k.shift & shift::ALT != 0 && k.shift & shift::CONTROL == 0
}

/// A key for windowed session `sid`, from the PM window that shows it
/// (RS2API Rs2VioKey): `k` as the keyboard produced it, `up` for a
/// release. It goes through the session's monitors and input mode like
/// a key typed on its full screen; Alt+Home switches it to the full
/// screen.
pub fn inject_key(sid: u32, k: KeyInfo, up: bool) {
    let ext = k.status & 0x02 != 0;
    if !up && is_alt_home(&k) && crate::session::set_windowed(sid, false) {
        return;
    }
    if crate::vdm::key_window(sid, k.scan & 0x7f | if up { 0x80 } else { 0 }, ext, if up { 0 } else { k.ch }, k.shift) {
        return;
    }
    let mut k = k;
    let mut flags = if ext { dd::SECONDARY } else { 0 };
    if up {
        flags |= dd::BREAK;
        k.ch = 0;
        k.status &= !0x40;
    }
    let raw = k.scan | if up { 0x80 } else { 0 };
    if is_shift_key(k.scan, ext) {
        // (no key for the program but in shift report mode)
        flags |= dd::SHIFT_KEY;
        k.ch = 0;
        k.status = 0x01;
    } else if !up && !crate::session::is_pty(sid) {
        // (TELNETD's keys are a program's already)
        let Some(t) = kbd::program_key(k) else { return };
        k = t;
    }
    let packet = crate::monitor::key_packet(raw, &k, flags);
    if crate::monitor::input(crate::monitor::Dev::Kbd, sid, &packet) {
        return;
    }
    deliver_key(sid, k, flags);
}

fn is_shift_key(code: u8, ext: bool) -> bool {
    matches!((code, ext), (0x2a, false) | (0x36, false) | (0x1d, _) | (0x38, _) | (0x3a, false) | (0x45, false) | (0x46, false))
}

/// The end of the monitor chain: a key packet (possibly changed by the
/// monitors) for session `sid`.
pub fn deliver_key(sid: u32, k: KeyInfo, flags: u16) {
    let shift_report = with(sid, |s| s.active().mask & mask::SHIFT_REPORT != 0);
    if flags & dd::BREAK != 0 || flags & dd::SHIFT_KEY == dd::SHIFT_KEY && k.status & 0x40 == 0 {
        // Breaks and shift keys reach KbdCharIn only in shift report mode.
        if shift_report && k.status & 0x01 != 0 {
            kbd::push(sid, KeyInfo { ch: 0, scan: 0, status: 0x01, shift: k.shift, time: k.time });
        }
        return;
    }
    let ctrl = k.shift & shift::CONTROL != 0;
    let binary = binary(sid);
    let popup = sid == crate::session::POPUP_SID;
    if ctrl && k.scan == 0x46 && k.status & 0x02 != 0 {
        if !popup {
            crate::api::signal::keyboard(sid, crate::api::signal::SIG_CTRLBREAK);
        }
        with(sid, |s| s.cooked.clear());
        return;
    }
    // Ctrl+S suspends output; the next key resumes it and is dropped.
    if with(sid, |s| core::mem::take(&mut s.paused)) {
        RESUME.wake_all();
        return;
    }
    if !binary && !popup {
        if k.ch == 3 && ctrl {
            crate::api::signal::keyboard(sid, crate::api::signal::SIG_CTRLC);
            with(sid, |s| s.cooked.clear());
            return;
        }
        if k.ch == 0x13 && ctrl {
            with(sid, |s| s.paused = true);
            return;
        }
        // PrtSc prints the screen (the session thread: it waits for the
        // printer).
        if k.scan == 0x37 && k.status & 0x02 != 0 && !ctrl {
            crate::session::post(crate::session::Work::PrintScreen(sid));
            return;
        }
    }
    kbd::push(sid, k);
}

/// Wait while output to session `sid` is suspended (Ctrl+S).
pub fn wait_output(sid: u32) {
    if !with(sid, |s| s.paused) {
        return;
    }
    RESUME.wait_until(None, || !SESS.lock().get(&sid).is_some_and(|s| s.paused));
}

/// Characters for the keyboard queue of a session (ANSI device status
/// reports).
pub fn inject(sid: u32, bytes: &[u8]) {
    let t = crate::irq::uptime_ms() as u32;
    for &b in bytes {
        kbd::push(sid, KeyInfo { ch: b, scan: 0, status: 0x40, shift: kbd::shift_state(), time: t });
    }
}

// ---- Line input ----

/// Read a line with the editing keys: Left/Right (with Ctrl: by word),
/// Home/End (with Ctrl: delete to there), Ins (insert or overwrite), Del,
/// Backspace, Esc (clear), F1/F3 (copy one/the rest
/// from the previous line); with `history`, Up and Down step through the
/// lines read before (as DOSKEY does: what CMD and other programs read
/// from CON). Ends at `turnaround` (CR), which is not stored. None if
/// interrupted (Ctrl+C, termination).
pub fn read_line(sid: u32, max: usize, echo: bool, turnaround: u8, history: bool) -> Option<Vec<u8>> {
    let template = with(sid, |s| s.template.clone());
    let lines: Vec<Vec<u8>> = if history { with(sid, |s| s.history.iter().cloned().collect()) } else { Vec::new() };
    // The history line shown (lines.len(): the line being typed, kept in
    // `typed` while an older one is shown).
    let mut at = lines.len();
    let mut typed: Vec<u8> = Vec::new();
    let mut insert = with(sid, |s| s.insert);
    let mut ed = Editor { buf: Vec::new(), pos: 0, start: cursor(), echo };
    loop {
        let k = kbd::get_key_from(sid, true)?;
        // 0xE0 is a grey key only with the extended bit: it is also a
        // character (р in code page 866, Ó in 850).
        let ext = k.ch == 0 || k.ch == 0xe0 && k.status & 0x02 != 0;
        match (k.ch, k.scan) {
            (c, _) if c == turnaround && !(ext && turnaround == 0) => break,
            (8, _) => ed.backspace(),
            (0x1b, _) => ed.clear(),
            (c, _) if !ext => {
                if ed.buf.len() < max || (!insert && ed.pos < ed.buf.len()) {
                    ed.put(c, insert);
                }
            }
            (_, 0x4b) => ed.move_to(ed.pos.saturating_sub(1)),
            (_, 0x4d) | (_, 0x3b) => {
                if ed.pos < ed.buf.len() && k.scan == 0x4d {
                    ed.move_to(ed.pos + 1);
                } else if let Some(&c) = template.get(ed.pos) {
                    if ed.buf.len() < max || ed.pos < ed.buf.len() {
                        ed.put(c, false);
                    }
                }
            }
            (_, 0x3d) => {
                while let Some(&c) = template.get(ed.pos) {
                    if ed.pos >= max {
                        break;
                    }
                    ed.put(c, false);
                }
            }
            (_, 0x47) => ed.move_to(0),
            (_, 0x4f) => {
                let n = ed.buf.len();
                ed.move_to(n);
            }
            // Ctrl+Left / Ctrl+Right: to a word's start.
            (_, 0x73) => {
                let word = |i: usize| ed.buf[i] != b' ' && (i == 0 || ed.buf[i - 1] == b' ');
                let to = (0..ed.pos).rev().find(|&i| word(i)).unwrap_or(0);
                ed.move_to(to);
            }
            (_, 0x74) => {
                let word = |i: usize| ed.buf[i] != b' ' && ed.buf[i - 1] == b' ';
                let to = (ed.pos + 1..ed.buf.len()).find(|&i| word(i)).unwrap_or(ed.buf.len());
                ed.move_to(to);
            }
            // Ctrl+End / Ctrl+Home: delete to the end / to the start.
            (_, 0x75) => {
                for _ in ed.pos..ed.buf.len() {
                    ed.delete();
                }
            }
            (_, 0x77) => {
                for _ in 0..ed.pos {
                    ed.backspace();
                }
            }
            (_, 0x52) => insert = !insert,
            (_, 0x53) => ed.delete(),
            // Up / Down: the previous / next line of the history.
            (_, 0x48 | 0x50) if history => {
                // (round in a circle, as CMD's on OS/2)
                let n = lines.len();
                if n == 0 {
                    continue;
                }
                let next = match (k.scan, at) {
                    (0x48, 0) => n - 1,
                    (0x48, _) => at - 1,
                    (_, i) if i == n => 0,
                    _ => at + 1,
                };
                if at == lines.len() {
                    typed = ed.buf.clone();
                }
                at = next;
                let line = lines.get(at).unwrap_or(&typed).clone();
                ed.clear();
                for &c in line.iter().take(max) {
                    ed.put(c, false);
                }
            }
            _ => {}
        }
    }
    let n = ed.buf.len();
    ed.move_to(n);
    with(sid, |s| {
        s.template = ed.buf.clone();
        s.insert = insert;
        if history && !ed.buf.iter().all(|&c| c == b' ') && s.history.back() != Some(&ed.buf) {
            if s.history.len() == HISTORY_LINES {
                s.history.pop_front();
            }
            s.history.push_back(ed.buf.clone());
        }
    });
    Some(ed.buf)
}

/// Lines kept for Up / Down per session.
const HISTORY_LINES: usize = 100;

fn cursor() -> (usize, usize) {
    crate::screen::with(|s| (s.cur_row, s.cur_col)).unwrap_or((0, 0))
}

/// The echoed line on the screen.
struct Editor {
    buf: Vec<u8>,
    pos: usize,
    /// Screen position of the first character.
    start: (usize, usize),
    echo: bool,
}

impl Editor {
    /// Screen position of character `i` (the line wraps at the screen
    /// width).
    fn at(&self, i: usize, cols: usize) -> (usize, usize) {
        let lin = self.start.1 + i;
        (self.start.0 + lin / cols, lin % cols)
    }

    fn move_to(&mut self, pos: usize) {
        self.pos = pos.min(self.buf.len());
        if !self.echo {
            return;
        }
        let pos = self.pos;
        crate::screen::with(|s| {
            let (mut r, mut c) = self.at(pos, s.cols);
            if c == 0 && r >= s.rows && pos > 0 {
                r -= 1;
                c = s.cols;
            }
            s.cur_row = r.min(s.rows - 1);
            s.cur_col = c;
            let shown = (s.cur_row, c.min(s.cols - 1));
            s.set_cursor(Some(shown));
        });
    }

    /// Redraw from character `from` to the end, blanking `extra` cells
    /// after it, then put the cursor back.
    fn redraw(&mut self, from: usize, extra: usize) {
        if !self.echo {
            return;
        }
        crate::screen::with(|s| {
            let attr = (s.attr as u16) << 8;
            for i in from..self.buf.len() + extra {
                let (r, c) = self.at(i, s.cols);
                let ch = self.buf.get(i).copied().unwrap_or(b' ');
                if r < s.rows {
                    s.put(r, c, attr | ch as u16);
                }
            }
        });
        let p = self.pos;
        self.move_to(p);
    }

    fn put(&mut self, c: u8, insert: bool) {
        if self.pos == self.buf.len() {
            self.buf.push(c);
            self.pos += 1;
            if self.echo {
                crate::console::write(&[c]);
                // Writing at the bottom right scrolled the screen.
                let (row, _) = cursor();
                let cols = crate::screen::with(|s| s.cols).unwrap_or(80);
                let (want, _) = self.at(self.pos.saturating_sub(1), cols);
                if want > row {
                    self.start.0 = self.start.0.saturating_sub(want - row);
                }
            }
            return;
        }
        if insert {
            self.buf.insert(self.pos, c);
        } else {
            self.buf[self.pos] = c;
        }
        let from = self.pos;
        self.pos += 1;
        self.redraw(from, 0);
    }

    fn backspace(&mut self) {
        if self.pos == 0 {
            return;
        }
        if self.pos == self.buf.len() {
            self.buf.pop();
            self.pos -= 1;
            if self.echo {
                let p = self.pos;
                self.redraw(p, 1);
            }
            return;
        }
        self.pos -= 1;
        self.buf.remove(self.pos);
        let p = self.pos;
        self.redraw(p, 1);
    }

    fn delete(&mut self) {
        if self.pos < self.buf.len() {
            self.buf.remove(self.pos);
            let p = self.pos;
            self.redraw(p, 1);
        }
    }

    fn clear(&mut self) {
        let n = self.buf.len();
        self.buf.clear();
        self.pos = 0;
        self.redraw(0, n);
    }
}

/// DosRead from CON. In ASCII mode: an edited line ending with CR LF,
/// handed out in pieces (programs read one byte at a time). In binary mode:
/// `len` characters as typed, extended keys as 0 and the scan code.
pub fn read_cooked(len: usize) -> Vec<u8> {
    let sid = crate::session::io_session();
    if binary(sid) {
        let mut v = Vec::new();
        while v.len() < len {
            let wait = v.is_empty();
            let Some(k) = kbd::get_key_from(sid, wait) else { break };
            if k.ch == 0 || k.ch == 0xe0 {
                v.push(0);
                if v.len() < len {
                    v.push(k.scan);
                }
            } else {
                v.push(k.ch);
            }
        }
        return v;
    }
    if with(sid, |s| s.cooked.is_empty()) {
        let echo = info(sid, 0).map_or(true, |i| i.mask & mask::ECHO_OFF == 0);
        let Some(mut line) = read_line(sid, 254, echo, b'\r', echo) else { return Vec::new() };
        if echo {
            crate::console::write(b"\r\n");
        }
        line.extend_from_slice(b"\r\n");
        with(sid, |s| s.cooked.extend(line));
    }
    with(sid, |s| {
        let n = len.min(s.cooked.len());
        s.cooked.drain(..n).collect()
    })
}
