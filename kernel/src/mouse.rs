//! Mouse: the PS/2 auxiliary device, USB and virtio mice feed motion here,
//! tablets and hypervisor pointers absolute positions (`motion_abs`); it is
//! turned into OS/2 mouse events (MOUEVENTINFO) for the foreground
//! session and moves the text-mode pointer.

use alloc::collections::{BTreeMap, VecDeque};
use core::sync::atomic::{AtomicU32, Ordering};

use crate::arch::idt::TrapFrame;
use crate::arch::{inb, outb};
use crate::sync::SpinLock;
use crate::task::WaitQueue;

/// Event bits (MOUEVENTINFO.fs and the event mask).
pub mod ev {
    pub const MOTION: u16 = 0x0001;
    pub const MOTION_WITH_BN1: u16 = 0x0002;
    pub const BN1: u16 = 0x0004;
    pub const MOTION_WITH_BN2: u16 = 0x0008;
    pub const BN2: u16 = 0x0010;
    pub const MOTION_WITH_BN3: u16 = 0x0020;
    pub const BN3: u16 = 0x0040;
}

#[derive(Clone, Copy, Default)]
pub struct Event {
    pub fs: u16,
    pub time: u32,
    pub row: i16,
    pub col: i16,
}

const QUEUE_MAX: usize = 64;

/// Per-session mouse state.
pub struct Session {
    pub open: bool,
    pub queue: VecDeque<Event>,
    pub event_mask: u16,
    pub dev_status: u16,
    /// Mickeys per 8 pixels (rows, columns).
    pub scale: (u16, u16),
    pub row: i32,
    pub col: i32,
    acc: (i32, i32),
    pub shown: bool,
    /// Cell under the drawn pointer: position and original content.
    drawn: Option<(usize, usize, u16)>,
    /// Buttons of the last event injected by the PM window of a windowed
    /// session.
    buttons: u8,
}

impl Session {
    /// A session's mouse state; the PM session moves its pointer a pixel
    /// a mickey (scale 8 mickeys per 8 pixels) where text sessions move
    /// it a cell per 16 mickeys down and 8 across.
    fn for_session(sid: u32) -> Self {
        let mut m = Self::new();
        if sid != 0 && sid == crate::session::pm_session() {
            m.scale = (8, 8);
        }
        m
    }

    const fn new() -> Self {
        Session {
            open: false,
            queue: VecDeque::new(),
            event_mask: 0x7f,
            dev_status: 0,
            scale: (16, 8),
            row: 12,
            col: 40,
            acc: (0, 0),
            shown: false,
            drawn: None,
            buttons: 0,
        }
    }
}

struct State {
    sessions: BTreeMap<u32, Session>,
    buttons: u8,
    /// PS/2 packet being assembled: 3 bytes, 4 with a wheel.
    packet: [u8; 4],
    have: usize,
    ps2: bool,
    /// The PS/2 mouse's ID: 0 plain, 3 IntelliMouse (a wheel), 4
    /// IntelliMouse Explorer (a wheel, a horizontal one, buttons 4-5).
    ps2_id: u8,
    /// Absolute data (VMWARE.KMD's pointer) arrived during the PS/2 packet.
    abs_seen: bool,
    /// Fractions (1/256 mickey) left over by acceleration and of pixels
    /// left over by the PM tracking speed, per axis.
    accel_rem: (i32, i32),
    pm_rem: (i32, i32),
}

static STATE: SpinLock<State> = SpinLock::new(State {
    sessions: BTreeMap::new(),
    buttons: 0,
    packet: [0; 4],
    have: 0,
    ps2: false,
    ps2_id: 0,
    abs_seen: false,
    accel_rem: (0, 0),
    pm_rem: (0, 0),
});
static WAITERS: WaitQueue = WaitQueue::new();

/// Run `f` on the mouse state of session `sid`.
pub fn with<R>(sid: u32, f: impl FnOnce(&mut Session) -> R) -> R {
    let mut s = STATE.lock();
    f(s.sessions.entry(sid).or_insert_with(|| Session::for_session(sid)))
}

/// Pointer acceleration of relative devices (mice, touchpads): 0 off,
/// 1 low, 2 medium, 3 high. Absolute pointers (tablets, hypervisor
/// pointers) and DOS sessions, whose programs do their own, get none.
static ACCEL: AtomicU32 = AtomicU32::new(2);
pub const ACCEL_MAX: u32 = 3;

pub fn acceleration() -> u32 {
    ACCEL.load(Ordering::Relaxed)
}

pub fn set_acceleration(level: u32) {
    ACCEL.store(level.min(ACCEL_MAX), Ordering::Relaxed);
}

/// Mickeys a packet moves before acceleration starts.
const ACCEL_THRESHOLD: i32 = 2;

/// The gain (1/256) for a packet that moved `speed` mickeys at `level`:
/// 1 up to the threshold, then rising linearly with the speed (a half,
/// one or two extra per 8 mickeys) to at most 2, 3 or 4 times.
fn accel_gain(level: u32, speed: i32) -> i32 {
    let (slope, max) = match level {
        0 => return 256,
        1 => (128, 512),
        2 => (256, 768),
        _ => (512, 1024),
    };
    (256 + (speed - ACCEL_THRESHOLD).max(0) * slope / 8).min(max)
}

/// Accelerate a packet's motion, carrying the fractions over to the next
/// one so slow movements are not lost.
fn accelerate(rem: &mut (i32, i32), dx: i32, dy: i32) -> (i32, i32) {
    let level = acceleration();
    if level == 0 || (dx == 0 && dy == 0) {
        return (dx, dy);
    }
    // |v| about: the larger component plus half the smaller.
    let (ax, ay) = (dx.abs(), dy.abs());
    let speed = ax.max(ay) + ax.min(ay) / 2;
    let gain = accel_gain(level, speed);
    let scale = |r: &mut i32, d: i32| {
        // A change of direction drops what was left over.
        if (*r > 0 && d < 0) || (*r < 0 && d > 0) {
            *r = 0;
        }
        let v = d * gain + *r;
        let q = v / 256;
        *r = v - q * 256;
        q
    };
    (scale(&mut rem.0, dx), scale(&mut rem.1, dy))
}

/// Whether a PS/2 mouse answered (the resource manager's PS2M port).
pub fn ps2_present() -> bool {
    STATE.lock().ps2
}

pub fn present() -> bool {
    let ps2 = STATE.lock().ps2;
    ps2 || crate::drivers::hid::mouse_present() || crate::ddk::input_pointer_present()
}

pub fn drop_session(sid: u32) {
    STATE.lock().sessions.remove(&sid);
}

/// Movements and clicks since boot (`bootdiag`).
pub static EVENTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Motion from a device: button bits (0 left, 1 right, 2 middle) and
/// movement with y growing downwards.
pub fn motion(buttons: u8, dx: i32, dy: i32) {
    crate::cpupower::busy();
    EVENTS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let fg = crate::session::foreground();
    if !crate::session::popup_active() && crate::vdm::mouse(fg, buttons, dx, dy) {
        return;
    }
    let (dx, dy, pdx, pdy) = {
        let mut s = STATE.lock();
        let s = &mut *s;
        let (dx, dy) = accelerate(&mut s.accel_rem, dx, dy);
        // The PM pointer: pixels from mickeys by the PM session's scale
        // factors (the Mouse object's tracking speed), 8 mickeys per 8
        // pixels by default.
        let pm = crate::session::pm_session();
        let (rs, cs) = s.sessions.get(&pm).map(|m| m.scale).unwrap_or((8, 8));
        let (rs, cs) = (rs.max(1) as i32, cs.max(1) as i32);
        let vx = dx * 8 + s.pm_rem.0;
        let vy = dy * 8 + s.pm_rem.1;
        let (px, py) = (vx / cs, vy / rs);
        s.pm_rem = (vx - px * cs, vy - py * rs);
        (dx, dy, px, py)
    };
    deliver(buttons, || crate::display::mouse(buttons, pdx, pdy), |m, rows, cols| {
        m.acc.0 += dy;
        m.acc.1 += dx;
        let (rs, cs) = (m.scale.0.max(1) as i32, m.scale.1.max(1) as i32);
        let (drow, dcol) = (m.acc.0 / rs, m.acc.1 / cs);
        m.acc.0 -= drow * rs;
        m.acc.1 -= dcol * cs;
        m.row = (m.row + drow).clamp(0, rows - 1);
        m.col = (m.col + dcol).clamp(0, cols - 1);
    });
}

/// The wheel turned: `v` notches up (away from the user; negative
/// down), `h` notches right (a tilt wheel; negative left). PM gets it
/// (EV_WHEEL); text sessions have no wheel in MOUEVENTINFO.
pub fn wheel(v: i32, h: i32) {
    if v == 0 && h == 0 {
        return;
    }
    let fg = crate::session::foreground();
    if fg == crate::session::pm_session() && !crate::session::popup_active() {
        crate::display::wheel(v, h);
    }
}

/// An absolute position from a device (VMware's vmmouse, tablets): `x` in
/// 0..=max_x across and `y` in 0..=max_y down the screen. In text mode
/// the pointer goes to the cell under that point of the framebuffer.
pub fn motion_abs(buttons: u8, x: u32, y: u32, max_x: u32, max_y: u32) {
    crate::cpupower::busy();
    EVENTS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let sid = crate::session::foreground();
    if !crate::session::popup_active() && crate::vdm::is_dos(sid) {
        let fx = (x as u64 * 65535 / max_x.max(1) as u64) as u32;
        let fy = (y as u64 * 65535 / max_y.max(1) as u64) as u32;
        crate::vdm::mouse_abs(sid, buttons, fx, fy);
        return;
    }
    let cell = crate::screen::framebuffer().and_then(|fb| {
        let (px, py) = crate::display::abs_to_pixels(&fb, x, y, max_x, max_y);
        crate::screen::with_session(sid, |sc| sc.cell_at(px as usize, py as usize))
    });
    deliver(buttons, || crate::display::mouse_abs(buttons, x, y, max_x, max_y), |m, _, _| {
        if let Some((row, col)) = cell {
            (m.row, m.col) = (row as i32, col as i32);
            m.acc = (0, 0);
        }
    });
}

/// Move the pointer of the foreground session with `place` (given the
/// screen's rows and columns) and queue the resulting event; the PM
/// session gets `pm` instead.
fn deliver(buttons: u8, pm: impl FnOnce(), place: impl FnOnce(&mut Session, i32, i32)) {
    let sid = crate::session::foreground();
    if sid == crate::session::pm_session() {
        pm();
        return;
    }
    let time = crate::irq::uptime_ms() as u32;
    let mut s = STATE.lock();
    let prev = core::mem::replace(&mut s.buttons, buttons);
    let Some(m) = s.sessions.get_mut(&sid) else { return };
    if !m.open {
        return;
    }
    let (rows, cols) = crate::screen::with_session(sid, |sc| (sc.rows as i32, sc.cols as i32)).unwrap_or((25, 80));
    let (orow, ocol) = (m.row, m.col);
    place(m, rows, cols);
    let moved = (m.row, m.col) != (orow, ocol);
    if !moved && prev == buttons {
        return;
    }
    queue_event(sid, m, prev, buttons, moved, time);
    if moved && m.shown {
        redraw(sid, m);
    }
    drop(s);
    WAITERS.wake_all();
}

/// Queue the event for a pointer move and/or button change in session
/// `sid` (through its mouse monitors).
fn queue_event(sid: u32, m: &mut Session, prev: u8, buttons: u8, moved: bool, time: u32) {
    // OS/2 button 1 is the left button, 2 the right, 3 the middle.
    let mut fs = 0;
    let bits = [(1u8, ev::BN1, ev::MOTION_WITH_BN1), (2, ev::BN2, ev::MOTION_WITH_BN2), (4, ev::BN3, ev::MOTION_WITH_BN3)];
    for (b, down, mv) in bits {
        if buttons & b != 0 {
            fs |= if moved { mv } else { down };
        }
    }
    if fs == 0 && moved {
        fs = ev::MOTION;
    }
    if fs & m.event_mask != 0 || (fs == 0 && prev != 0) {
        let e = Event { fs: fs & m.event_mask, time, row: m.row as i16, col: m.col as i16 };
        // Mouse monitors see the event first.
        if !crate::monitor::input(crate::monitor::Dev::Mouse, sid, &crate::monitor::mouse_packet(&e)) {
            if m.queue.len() >= QUEUE_MAX {
                m.queue.pop_front();
            }
            m.queue.push_back(e);
        }
    }
}

/// A mouse event for windowed session `sid` from the PM window that shows
/// it (RS2API Rs2VioMouse): the pointer is over cell (`row`, `col`) with
/// `buttons` (bit 0 left, 1 right, 2 middle) down. Ignored unless the
/// session opened the mouse.
pub fn inject(sid: u32, buttons: u8, row: i32, col: i32) {
    let time = crate::irq::uptime_ms() as u32;
    let (rows, cols) = crate::screen::with_session(sid, |sc| (sc.rows as i32, sc.cols as i32)).unwrap_or((25, 80));
    let mut s = STATE.lock();
    let Some(m) = s.sessions.get_mut(&sid) else { return };
    if !m.open {
        return;
    }
    let (row, col) = (row.clamp(0, rows - 1), col.clamp(0, cols - 1));
    let prev = core::mem::replace(&mut m.buttons, buttons);
    let moved = (row, col) != (m.row, m.col);
    if !moved && prev == buttons {
        return;
    }
    (m.row, m.col) = (row, col);
    m.acc = (0, 0);
    queue_event(sid, m, prev, buttons, moved, time);
    drop(s);
    WAITERS.wake_all();
}

/// Whether session `sid` opened the mouse (MouOpen).
pub fn is_open(sid: u32) -> bool {
    STATE.lock().sessions.get(&sid).is_some_and(|m| m.open)
}

/// An event that went through the mouse monitors of session `sid`.
pub fn monitor_deliver(sid: u32, e: Event) {
    with(sid, |m| {
        if m.queue.len() >= QUEUE_MAX {
            m.queue.pop_front();
        }
        m.queue.push_back(e);
    });
    WAITERS.wake_all();
}

/// Next event of the calling thread's session.
pub fn read(sid: u32, wait: bool) -> Option<Event> {
    loop {
        if let Some(e) = with(sid, |m| m.queue.pop_front()) {
            return Some(e);
        }
        if !wait || !WAITERS.wait_until(None, || with(sid, |m| !m.queue.is_empty())) {
            return None;
        }
    }
}

// ---- The text-mode pointer: the cell under it with inverted colours ----

fn undraw(sid: u32, m: &mut Session) {
    let Some((r, c, cell)) = m.drawn.take() else { return };
    crate::screen::with_session(sid, |s| {
        // Leave the cell alone if it was rewritten meanwhile.
        if r < s.rows && c < s.cols && s.cell(r, c) == invert(cell) {
            s.put(r, c, cell);
        }
    });
}

fn invert(cell: u16) -> u16 {
    cell ^ 0x7700
}

fn redraw(sid: u32, m: &mut Session) {
    undraw(sid, m);
    if !m.shown {
        return;
    }
    let (r, c) = (m.row as usize, m.col as usize);
    m.drawn = crate::screen::with_session(sid, |s| {
        // In a PM window the PM pointer shows where the mouse is.
        if r >= s.rows || c >= s.cols || s.windowed {
            return None;
        }
        let cell = s.cell(r, c);
        s.put(r, c, invert(cell));
        Some((r, c, cell))
    })
    .flatten();
}

pub fn show(sid: u32, on: bool) {
    let mut s = STATE.lock();
    let m = s.sessions.entry(sid).or_insert_with(|| Session::for_session(sid));
    m.shown = on;
    redraw(sid, m);
}

pub fn set_pos(sid: u32, row: i32, col: i32) {
    let mut s = STATE.lock();
    let m = s.sessions.entry(sid).or_insert_with(|| Session::for_session(sid));
    m.row = row;
    m.col = col;
    m.acc = (0, 0);
    if m.shown {
        redraw(sid, m);
    }
}

// ---- PS/2 auxiliary device ----

fn wait_write() -> bool {
    for _ in 0..100_000 {
        if unsafe { inb(0x64) } & 2 == 0 {
            return true;
        }
    }
    false
}

fn wait_read() -> bool {
    for _ in 0..100_000 {
        if unsafe { inb(0x64) } & 1 != 0 {
            return true;
        }
    }
    false
}

/// Write a controller command (port 0x64) or data byte (port 0x60).
fn ctl(cmd: u8) -> bool {
    wait_write() && {
        unsafe { outb(0x64, cmd) };
        true
    }
}

fn data(b: u8) -> bool {
    wait_write() && {
        unsafe { outb(0x60, b) };
        true
    }
}

/// Send a byte to the mouse and expect an acknowledgement.
fn aux_command(b: u8) -> bool {
    ctl(0xd4) && data(b) && wait_read() && unsafe { inb(0x60) } == 0xfa
}

/// Enable the PS/2 mouse, if there is one, on IRQ 12.
pub fn init() {
    // Enable the auxiliary port and its interrupt in the configuration byte.
    let ok = ctl(0xa8) && ctl(0x20) && wait_read() && {
        let cfg = (unsafe { inb(0x60) } | 0x02) & !0x20;
        ctl(0x60) && data(cfg)
    };
    // Defaults, then streaming.
    if !ok || !aux_command(0xf6) {
        return;
    }
    // The wheel: IntelliMouse's knock (sample rates 200, 100, 80) makes a
    // wheel mouse answer ID 3 and send 4-byte packets; then the
    // Explorer's (200, 200, 80) ID 4, with a horizontal wheel.
    let mut id = 0;
    if knock(&[200, 100, 80]) == Some(3) {
        id = 3;
        if knock(&[200, 200, 80]) == Some(4) {
            id = 4;
        }
    }
    // Back to the default rate (100 a second).
    let _ = aux_command(0xf3) && aux_command(100);
    if !aux_command(0xf4) {
        return;
    }
    {
        let mut s = STATE.lock();
        s.ps2 = true;
        s.ps2_id = id;
    }
    crate::irq::register(12, irq);
    match id {
        3 => crate::println!("mouse: PS/2, wheel"),
        4 => crate::println!("mouse: PS/2, wheels (IntelliMouse Explorer)"),
        _ => crate::println!("mouse: PS/2"),
    }
    // A module's pointer that signals through this port (VMWARE.KMD's
    // absolute pointer) starts now.
    crate::ddk::input_aux_ready();
}

/// Set the sample rates `rates` in turn and read the mouse's ID.
fn knock(rates: &[u8]) -> Option<u8> {
    for &r in rates {
        if !aux_command(0xf3) || !aux_command(r) {
            return None;
        }
    }
    (aux_command(0xf2) && wait_read()).then(|| unsafe { inb(0x60) })
}

fn irq(_f: &mut TrapFrame) {
    let b = unsafe { inb(0x60) };
    // With VMware's absolute pointer (VMWARE.KMD) the PS/2 packets signal
    // its data, which the module hands over now; a packet without any is
    // ordinary relative motion (QEMU sends those for relative input
    // devices).
    let aux = crate::ddk::input_aux_interrupt().unwrap_or(0);
    let abs = aux & rs2_ddk::AUX_TAKEN != 0;
    let (pkt, abs) = {
        let mut s = STATE.lock();
        s.abs_seen |= abs;
        // Byte 0 always has bit 3 set: resynchronise on it (skipping
        // stray acknowledgements, 0xFA, which look like overflow).
        if s.have == 0 && (b & 0x08 == 0 || b & 0xc0 != 0) {
            return;
        }
        let n = s.have;
        s.packet[n] = b;
        s.have += 1;
        if s.have < if s.ps2_id >= 3 { 4 } else { 3 } {
            return;
        }
        s.have = 0;
        ((s.packet, s.ps2_id), core::mem::take(&mut s.abs_seen))
    };
    let (pkt, id) = pkt;
    if abs {
        return;
    }
    let mut dx = pkt[1] as i32;
    let mut dy = pkt[2] as i32;
    if pkt[0] & 0x10 != 0 {
        dx -= 256;
    }
    if pkt[0] & 0x20 != 0 {
        dy -= 256;
    }
    if pkt[0] & 0xc0 != 0 {
        return; // overflow
    }
    // PS/2 y grows upwards. Buttons held on the absolute pointer stay
    // held.
    let held = (aux & 7) as u8;
    motion(pkt[0] & 7 | held, dx, -dy);
    // The wheel byte counts notches towards the user (Linux's psmouse
    // decodes it the same way).
    let z = pkt[3];
    let sext = |v: u8, bits: u32| ((v as i32) << (32 - bits)) >> (32 - bits);
    match id {
        3 => wheel(-(z as i8 as i32), 0),
        // Explorer 4.0: bits 6-7 say which wheel moved by the low six
        // bits; otherwise the low four are the wheel, bits 4-5 buttons 4
        // and 5.
        4 => match z & 0xc0 {
            0x80 => wheel(-sext(z, 6), 0),
            0x40 => wheel(0, -sext(z, 6)),
            _ => wheel(-sext(z, 4), 0),
        },
        _ => {}
    }
}
