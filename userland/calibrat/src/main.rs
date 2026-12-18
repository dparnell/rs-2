//! CALIBRAT.EXE: touch screen calibration, as the Touch object's
//! Calibrate starts it (IBM's CALIBRAT.EXE with `-u`; rs2's own program).
//!
//! It covers the screen and shows three targets in turn; the user presses
//! the centre of each. While it measures, the touch layer moves nothing
//! (`TOUCH$` 0x45) and the program reads each touch's raw position
//! (0x44). From the three points it works out the affine map from the
//! panel to the screen and hands it to the touch layer (0x43); then the
//! pointer follows the finger again and it asks whether the result is
//! accurate: **Yes** keeps the calibration (OS2.INI `PM_Touch`
//! `Calibration`, which the shell gives the touch layer at each start),
//! **No** measures again and **Quit** (or Esc at any time) puts back the
//! calibration it started with.
//!
//! `CALIBRAT -u` (IBM's switch, accepted and ignored) or `CALIBRAT`.

#![no_std]
#![no_main]

extern crate alloc;

#[path = "../../appinst/src/pm.rs"]
#[allow(dead_code)]
mod pm;

use alloc::vec::Vec;

use pm::*;

os2::entry!(main);

const CLASS: &[u8] = b"Rs2Calibrate\0";
const WC_BUTTON: &[u8] = b"#3\0";
const WM_TIMER: u32 = 0x0024;
const TID_POLL: u32 = 1;
const ID_YES: u32 = 1;
const ID_NO: u32 = 2;
const ID_QUIT: u32 = 3;
const HINI_USER: u32 = 0xffff_ffff;

unsafe extern "C" {
    #[link_name = "PMWIN.884"]
    fn WinStartTimer(hab: u32, h: u32, id: u32, ms: u32) -> u32;
    #[link_name = "PMWIN.885"]
    fn WinStopTimer(hab: u32, h: u32, id: u32) -> u32;
    #[link_name = "PMWIN.913"]
    fn WinDrawText(hps: u32, cch: i32, text: *const u8, r: *mut RectL, fg: i32, bg: i32, fl: u32) -> i32;
    #[link_name = "PMSHAPI.118"]
    fn PrfWriteProfileData(hini: u32, app: *const u8, key: *const u8, data: *const u8, len: u32) -> u32;
}

/// The targets, in thousandths of the screen from its top left.
const TARGETS: [(i64, i64); 3] = [(125, 125), (875, 500), (375, 875)];

struct State {
    hab: u32,
    client: u32,
    /// The target being measured; TARGETS.len() while asking.
    step: usize,
    /// The raw positions measured (0..=65535 each).
    got: Vec<(i64, i64)>,
    pressing: bool,
    last: (i64, i64),
    seq: u32,
    /// The calibration it started with (Quit puts it back).
    old: [u8; 24],
    new: [u8; 24],
    message: &'static [u8],
}

static mut STATE: Option<State> = None;

fn st() -> &'static mut State {
    unsafe { (*core::ptr::addr_of_mut!(STATE)).as_mut().unwrap() }
}

/// DosDevIOCtl on `\DEV\TOUCH$` (category 0x81).
fn touch_ioctl(f: u32, params: &mut [u8], data: &mut [u8]) -> bool {
    let (mut h, mut act) = (0u32, 0u32);
    if unsafe { os2::dos::DosOpen(b"\\DEV\\TOUCH$\0".as_ptr(), &mut h, &mut act, 0, 0, 1, 0x42, core::ptr::null_mut()) } != 0 {
        return false;
    }
    let (mut cbp, mut cbd) = (params.len() as u32, data.len() as u32);
    let ptr = |v: &mut [u8]| if v.is_empty() { core::ptr::null_mut() } else { v.as_mut_ptr() };
    let rc = unsafe { os2::dos::DosDevIOCtl(h, 0x81, f, ptr(params), cbp, &mut cbp, ptr(data), cbd, &mut cbd) };
    unsafe { os2::dos::DosClose(h) };
    rc == 0
}

fn measuring(on: bool) {
    touch_ioctl(0x45, &mut (on as u16).to_le_bytes(), &mut []);
}

/// (sequence, contact, x, y, devices) from 0x44.
fn raw() -> Option<(u32, bool, i64, i64, u32)> {
    let mut d = [0u8; 16];
    if !touch_ioctl(0x44, &mut [], &mut d) {
        return None;
    }
    let w = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
    let l = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    Some((l(0), w(4) != 0, w(8) as i64, w(10) as i64, l(12)))
}

/// The map that takes the raw points to the targets (16.16 fixed point,
/// screen 0..=65535): x' = (a*x + b*y) / 65536 + c, y' likewise.
fn solve(raw: &[(i64, i64)]) -> Option<[i32; 6]> {
    let p: Vec<(f64, f64)> = raw.iter().map(|&(x, y)| (x as f64, y as f64)).collect();
    let t: Vec<(f64, f64)> = TARGETS.iter().map(|&(x, y)| ((x * 65535 / 1000) as f64, (y * 65535 / 1000) as f64)).collect();
    // | x0 y0 1 |   | a |   | t0 |
    // | x1 y1 1 | * | b | = | t1 |  (Cramer's rule), for x' and for y'.
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let m = [[p[0].0, p[0].1, 1.0], [p[1].0, p[1].1, 1.0], [p[2].0, p[2].1, 1.0]];
    let d = det(m);
    // Points too close together or in a line.
    if d.abs() < 1.0e6 {
        return None;
    }
    let mut out = [0i32; 6];
    for (k, col) in [[t[0].0, t[1].0, t[2].0], [t[0].1, t[1].1, t[2].1]].into_iter().enumerate() {
        let mut coef = [0f64; 3];
        for (j, c) in coef.iter_mut().enumerate() {
            let mut mm = m;
            for (i, row) in mm.iter_mut().enumerate() {
                row[j] = col[i];
            }
            *c = det(mm) / d;
        }
        let r = |v: f64| if v < 0.0 { (v - 0.5) as i64 } else { (v + 0.5) as i64 };
        out[k * 3] = r(coef[0] * 65536.0).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        out[k * 3 + 1] = r(coef[1] * 65536.0).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        out[k * 3 + 2] = r(coef[2]).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    }
    Some(out)
}

fn cal_bytes(c: &[i32; 6]) -> [u8; 24] {
    let mut b = [0u8; 24];
    for (i, v) in c.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    b
}

fn set_calibration(b: &[u8; 24]) -> bool {
    let mut p = *b;
    touch_ioctl(0x43, &mut p, &mut [])
}

fn child(parent: u32, class: &[u8], text: &[u8], style: u32, id: u32) -> u32 {
    let t = z(text);
    unsafe { WinCreateWindow(parent, class.as_ptr(), t.as_ptr(), style, 0, 0, 0, 0, parent, HWND_TOP, id, core::ptr::null(), core::ptr::null()) }
}

fn buttons(show: bool) {
    let s = st();
    let r = window_rect(s.client);
    let (bw, bh) = (90, 30);
    let y = r.t / 2 - 80;
    for (i, id) in [ID_YES, ID_NO, ID_QUIT].into_iter().enumerate() {
        let h = unsafe { WinWindowFromID(s.client, id) };
        let x = r.r / 2 - (3 * bw + 2 * 20) / 2 + i as i32 * (bw + 20);
        unsafe {
            WinSetWindowPos(h, HWND_TOP, x, y, bw, bh, SWP_MOVE | SWP_SIZE | SWP_ZORDER);
            WinShowWindow(h, show as u32);
        }
    }
}

fn restart() {
    let s = st();
    s.step = 0;
    s.got.clear();
    s.pressing = false;
    s.message = b"";
    buttons(false);
    measuring(true);
    if let Some((seq, ..)) = raw() {
        s.seq = seq;
    }
    unsafe { WinInvalidateRect(s.client, core::ptr::null(), 0) };
}

fn finish_measuring() {
    let s = st();
    measuring(false);
    match solve(&s.got) {
        Some(c) => {
            s.new = cal_bytes(&c);
            if set_calibration(&s.new) {
                s.message = b"Are you satisfied with the accuracy of this calibration?";
                buttons(true);
            } else {
                s.message = b"The touch screen did not take this calibration. Press the targets again.";
                restart_keep_message();
            }
        }
        None => {
            s.message = b"The touches were too close together. Press the centre of each target.";
            restart_keep_message();
        }
    }
    unsafe { WinInvalidateRect(s.client, core::ptr::null(), 0) };
}

fn restart_keep_message() {
    let m = st().message;
    restart();
    st().message = m;
}

fn quit(restore: bool) {
    let s = st();
    measuring(false);
    if restore {
        set_calibration(&s.old);
    }
    unsafe {
        WinStopTimer(s.hab, s.client, TID_POLL);
        WinPostMsg(s.client, WM_QUIT, 0, 0);
    }
}

fn poll() {
    let s = st();
    if s.step >= TARGETS.len() {
        return;
    }
    let Some((seq, contact, x, y, _)) = raw() else { return };
    let changed = seq != s.seq;
    s.seq = seq;
    if contact {
        s.pressing = true;
        s.last = (x, y);
        return;
    }
    // Released (or a whole tap between two looks).
    if s.pressing || changed {
        let at = if s.pressing { s.last } else { (x, y) };
        s.pressing = false;
        s.got.push(at);
        s.step += 1;
        s.message = b"";
        if s.step == TARGETS.len() {
            finish_measuring();
        }
        unsafe { WinInvalidateRect(s.client, core::ptr::null(), 0) };
    }
}

fn centred(hps: u32, r: &RectL, y: i32, t: &[u8], color: i32) {
    let mut rr = RectL { l: r.l, b: y, r: r.r, t: y + 20 };
    // DT_CENTER | DT_VCENTER
    unsafe { WinDrawText(hps, t.len() as i32, t.as_ptr(), &mut rr, color, 0, 0x0100 | 0x0400) };
}

fn paint(h: u32) {
    let s = st();
    let mut ur = RectL::default();
    let hps = unsafe { WinBeginPaint(h, 0, &mut ur) };
    let r = window_rect(h);
    unsafe { WinFillRect(hps, &r, CLR_WHITE) };
    let mid = r.t / 2;
    centred(hps, &r, mid + 60, b"Touch Calibration", CLR_BLACK);
    if s.step < TARGETS.len() {
        centred(hps, &r, mid + 30, b"Press the center of the target firmly and accurately.", CLR_BLACK);
        let line = alloc::format!("Target {} of {}.  Esc cancels.", s.step + 1, TARGETS.len());
        centred(hps, &r, mid + 6, line.as_bytes(), CLR_DARKBLUE);
        let (fx, fy) = TARGETS[s.step];
        let x = (fx * r.r as i64 / 1000) as i32;
        let y = r.t - (fy * r.t as i64 / 1000) as i32;
        unsafe {
            // CLR_RED, then black: two squares and a cross.
            GpiSetColor(hps, 2);
            for d in [18, 9] {
                GpiMove(hps, &PointL { x: x - d, y: y - d });
                GpiBox(hps, DRO_OUTLINE, &PointL { x: x + d, y: y + d }, 0, 0);
            }
            GpiSetColor(hps, CLR_BLACK);
            GpiMove(hps, &PointL { x: x - 28, y });
            GpiLine(hps, &PointL { x: x + 28, y });
            GpiMove(hps, &PointL { x, y: y - 28 });
            GpiLine(hps, &PointL { x, y: y + 28 });
        }
    }
    if !s.message.is_empty() {
        centred(hps, &r, mid - 30, s.message, CLR_BLACK);
    }
    unsafe { WinEndPaint(hps) };
}

extern "C" fn client_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_PAINT => {
            paint(h);
            0
        }
        WM_TIMER if a == TID_POLL => {
            poll();
            0
        }
        WM_COMMAND => {
            match a & 0xffff {
                ID_YES => {
                    let s = st();
                    unsafe { PrfWriteProfileData(HINI_USER, b"PM_Touch\0".as_ptr(), b"Calibration\0".as_ptr(), s.new.as_ptr(), 24) };
                    quit(false);
                }
                ID_NO => {
                    set_calibration(&st().old);
                    restart();
                }
                ID_QUIT => quit(true),
                _ => {}
            }
            0
        }
        WM_CHAR => {
            let (fl, vk) = (a & 0xffff, b >> 16);
            if fl & KC_KEYUP == 0 && fl & KC_VIRTUALKEY != 0 && vk == VK_ESC {
                quit(true);
            }
            1
        }
        WM_CLOSE => {
            quit(true);
            0
        }
        _ => unsafe { WinDefWindowProc(h, msg, a, b) },
    }
}

fn main(_s: &os2::Startup) -> u32 {
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    let mut old = [0u8; 24];
    let ok = touch_ioctl(0x42, &mut [], &mut old);
    let devices = raw().map_or(0, |r| r.4);
    if !ok || devices == 0 {
        let t = z(b"No touch screen is connected, so there is nothing to calibrate.");
        unsafe { WinMessageBox(HWND_DESKTOP, HWND_DESKTOP, t.as_ptr(), b"Touch Calibration\0".as_ptr(), 0, MB_OK | MB_ERROR | MB_MOVEABLE) };
        unsafe {
            WinDestroyMsgQueue(hmq);
            WinTerminate(hab);
        }
        return 1;
    }
    unsafe {
        *core::ptr::addr_of_mut!(STATE) = Some(State {
            hab,
            client: 0,
            step: 0,
            got: Vec::new(),
            pressing: false,
            last: (0, 0),
            seq: 0,
            old,
            new: old,
            message: b"",
        });
        WinRegisterClass(hab, CLASS.as_ptr(), client_proc, WS_CLIPCHILDREN, 0);
    }
    // No frame: the client covers the screen.
    let mut fcf = FCF_TASKLIST;
    let mut client = 0u32;
    let frame = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0, &mut fcf, CLASS.as_ptr(), b"Touch Calibration\0".as_ptr(), WS_CLIPCHILDREN, 0, 0, &mut client) };
    st().client = client;
    for (id, t) in [(ID_YES, &b"~Yes"[..]), (ID_NO, b"~No"), (ID_QUIT, b"~Quit")] {
        child(client, WC_BUTTON, t, BS_PUSHBUTTON | WS_TABSTOP, id);
    }
    let (sw, sh) = (sysval(SV_CXSCREEN), sysval(SV_CYSCREEN));
    unsafe {
        WinSetWindowPos(frame, HWND_TOP, 0, 0, sw, sh, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE | SWP_ZORDER);
        WinSetFocus(HWND_DESKTOP, client);
        WinStartTimer(hab, client, TID_POLL, 30);
    }
    restart();
    let mut q = QMsg::default();
    while unsafe { WinGetMsg(hab, &mut q, 0, 0, 0) } != 0 {
        unsafe { WinDispatchMsg(hab, &q) };
    }
    measuring(false);
    unsafe {
        WinDestroyWindow(frame);
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    0
}
