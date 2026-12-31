//! Moving and sizing frames: WM_QUERYTRACKINFO, WM_QUERYBORDERSIZE and
//! WM_SETBORDERSIZE, borders by the style, the keyboard's Move and Size,
//! and (`PMXTEST TRACK`, tools/scripts/frametest.py moves the mouse) a
//! window without a border or title bar that its client moves and sizes
//! with WM_TRACKFRAME.

use core::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};

use os2::*;

use crate::pm::*;
use crate::{check, pump, pump_for};

unsafe extern "C" {
    #[link_name = "PMWIN.899"]
    fn WinWindowFromID(h: u32, id: u32) -> u32;
    #[link_name = "PMWIN.929"]
    fn WinSubclassWindow(h: u32, p: WndProc) -> u32;
    #[link_name = "PMWIN.874"]
    fn WinSetWindowBits(h: u32, i: i32, v: u32, mask: u32) -> u32;
    #[link_name = "PMWIN.873"]
    fn WinSetSysValue(desk: u32, i: i32, v: i32) -> u32;
}

const WM_BUTTON1DOWN: u32 = 0x0071;
const WM_UPDATEFRAME: u32 = 0x0042;
const WM_SETBORDERSIZE: u32 = 0x0044;
const WM_TRACKFRAME: u32 = 0x0045;
const WM_QUERYTRACKINFO: u32 = 0x004c;
const WM_QUERYBORDERSIZE: u32 = 0x004d;
const WM_SYSCOMMAND: u32 = 0x0021;
const FID_CLIENT: u32 = 0x8008;
const SC_SIZE: u32 = 0x8000;
const SC_MOVE: u32 = 0x8001;

/// The frame's own procedure.
static OLD: AtomicU32 = AtomicU32::new(0);
/// What the subclassed frame does: 1 limits, 2 no border, 4 may not be
/// moved.
static DOES: AtomicU32 = AtomicU32::new(0);
/// The client's press sends WM_TRACKFRAME with these; the answer, and
/// where the frame was when it came.
static TF: AtomicU32 = AtomicU32::new(0);
static ANSWER: AtomicI32 = AtomicI32::new(-1);
static AT: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];

extern "C" fn frame_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let old: WndProc = unsafe { core::mem::transmute(OLD.load(Relaxed) as usize) };
    let does = DOES.load(Relaxed);
    if msg == WM_QUERYTRACKINFO && does & 4 != 0 {
        return 0;
    }
    if msg == WM_QUERYBORDERSIZE && does & 2 != 0 {
        unsafe { (mp1 as *mut [i32; 2]).write_unaligned([0, 0]) };
        return 1;
    }
    let r = old(h, msg, mp1, mp2);
    if msg == WM_QUERYTRACKINFO && does & 1 != 0 {
        unsafe { ((mp2 + 56) as *mut [i32; 4]).write_unaligned([300, 200, 500, 400]) };
    }
    r
}

extern "C" fn client_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    if msg == WM_BUTTON1DOWN && TF.load(Relaxed) != 0 {
        let f = frame_of(h);
        let r = unsafe { WinSendMsg(f, WM_TRACKFRAME, TF.load(Relaxed), 0) };
        for (a, v) in AT.iter().zip(pos(f)) {
            a.store(v, Relaxed);
        }
        ANSWER.store(r as i32, Relaxed);
        return 1;
    }
    unsafe { WinDefWindowProc(h, msg, mp1, mp2) }
}

static FRAME: AtomicU32 = AtomicU32::new(0);
fn frame_of(_client: u32) -> u32 {
    FRAME.load(Relaxed)
}

/// x, y, cx, cy.
fn pos(h: u32) -> [i32; 4] {
    let mut s = [0i32; 9];
    unsafe { WinQueryWindowPos(h, s.as_mut_ptr()) };
    [s[4], s[3], s[2], s[1]]
}

fn make(hab: u32, fcf: u32) -> u32 {
    let (mut fcf, mut client) = (fcf, 0);
    unsafe {
        WinRegisterClass(hab, b"PmxTrack\0".as_ptr(), client_proc, 4, 0);
        let f = WinCreateStdWindow(HWND_DESKTOP, 0, &mut fcf, b"PmxTrack\0".as_ptr(), b"Track\0".as_ptr(), 0, 0, 1, &mut client);
        OLD.store(WinSubclassWindow(f, frame_proc), Relaxed);
        FRAME.store(f, Relaxed);
        // SWP_SHOW, SWP_ZORDER, SWP_ACTIVATE.
        WinSetWindowPos(f, 3, 200, 200, 400, 300, SWP_SIZE | SWP_MOVE | 0x8c);
        pump(hab);
        f
    }
}

fn border(f: u32) -> [i32; 2] {
    let mut b = [-1i32; 2];
    unsafe { WinSendMsg(f, WM_QUERYBORDERSIZE, b.as_mut_ptr() as u32, 0) };
    b
}

/// The system command, with these keys waiting for it.
fn keys(hab: u32, f: u32, sc: u32, vks: &[u32]) {
    let focus = unsafe { WinQueryFocus(HWND_DESKTOP) };
    for &vk in vks {
        // KC_VIRTUALKEY.
        unsafe { WinPostMsg(focus, WM_CHAR, 0x0002 | 1 << 16, vk << 16) };
    }
    unsafe { WinSendMsg(f, WM_SYSCOMMAND, sc, 0) };
    pump(hab);
}

const ESC: u32 = 0x0f;
const LEFT: u32 = 0x15;
const UP: u32 = 0x16;
const RIGHT: u32 = 0x17;
const ENTER: u32 = 0x1e;

pub fn checks(hab: u32) {
    // FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER.
    let f = make(hab, 1 | 2 | 8);
    let client = unsafe { WinWindowFromID(f, FID_CLIENT) };
    let mut ti = [0i32; 19];
    let r = unsafe { WinSendMsg(f, WM_QUERYTRACKINFO, 0x1f, ti.as_mut_ptr() as u32) };
    let b = border(f);
    check("track: WM_QUERYTRACKINFO", r == 1 && ti[6..10] == [200, 200, 600, 500] && ti[0] == b[0] && ti[14] > 2 * b[0] && ti[15] > 2 * b[1] && ti[16] == 0x7fff && ti[10] == 0);
    let inner = pos(client);
    let r = unsafe { WinSendMsg(f, WM_SETBORDERSIZE, b[0] as u32 + 6, b[1] as u32 + 4) };
    pump(hab);
    check("track: WM_SETBORDERSIZE", r == 1 && border(f) == [b[0] + 6, b[1] + 4] && pos(f) == [194, 196, 412, 308] && pos(client)[2..] == inner[2..] && pos(client)[0] == b[0] + 6);
    unsafe { WinSendMsg(f, WM_SETBORDERSIZE, b[0] as u32, b[1] as u32) };
    check("track: its old border again", pos(f) == [200, 200, 400, 300] && pos(client) == inner);
    DOES.store(2, Relaxed);
    unsafe { WinSendMsg(f, WM_UPDATEFRAME, 8, 0) };
    check("track: no border by WM_QUERYBORDERSIZE", pos(client)[0] == 0 && pos(client)[1] == 0 && pos(client)[2] == 400);
    DOES.store(0, Relaxed);
    // FS_SIZEBORDER.
    let had = unsafe { WinQueryWindowULong(f, -2) } & 0x800 != 0;
    unsafe {
        WinSetWindowBits(f, -2, 0, 0x800);
        WinSendMsg(f, WM_UPDATEFRAME, 8, 0);
    }
    check("track: no border by the style", had && border(f) == [0, 0] && pos(client)[2] == 400);
    unsafe {
        WinSetWindowBits(f, -2, 0x800, 0x800);
        WinSendMsg(f, WM_UPDATEFRAME, 8, 0);
    }
    check("track: and with one again", border(f) == b && pos(client) == inner);
    keys(hab, f, SC_MOVE, &[RIGHT, RIGHT, UP, ENTER]);
    let p = pos(f);
    check("track: moved with the keys", p[0] == 200 + 2 * ti[4] && p[1] == 200 + ti[5] && p[2..] == [400, 300]);
    keys(hab, f, SC_MOVE, &[LEFT, LEFT, ESC]);
    check("track: Esc puts it back", pos(f) == p);
    keys(hab, f, SC_SIZE, &[RIGHT, RIGHT, UP, UP, ENTER]);
    let q = pos(f);
    check("track: sized with the keys", q[..2] == p[..2] && q[2] == 400 + ti[4] && q[3] == 300 + ti[5]);
    DOES.store(1, Relaxed);
    let mut many = [LEFT; 31];
    many[0] = RIGHT;
    many[30] = ENTER;
    keys(hab, f, SC_SIZE, &many);
    check("track: not under ptlMinTrackSize", pos(f)[2] == 300);
    DOES.store(4, Relaxed);
    keys(hab, f, SC_MOVE, &[]);
    check("track: WM_QUERYTRACKINFO says no", pos(f)[..2] == p[..2]);
    DOES.store(0, Relaxed);
    check("track: no button, no tracking", unsafe { WinSendMsg(f, WM_TRACKFRAME, 0xf, 0) } == 0);
    unsafe { WinDestroyWindow(f) };
    pump(hab);
}

/// Wait for the mouse's step (at most 15 s); WM_TRACKFRAME's answer and
/// the place then.
fn step(hab: u32, name: &str, tf: u32) -> (i32, [i32; 4]) {
    ANSWER.store(-1, Relaxed);
    TF.store(tf, Relaxed);
    println!("pmxtest ready: {name}");
    for _ in 0..150 {
        pump_for(hab, 100);
        if ANSWER.load(Relaxed) != -1 {
            break;
        }
    }
    pump_for(hab, 500);
    (ANSWER.load(Relaxed), core::array::from_fn(|i| AT[i].load(Relaxed)))
}

pub fn mouse(hab: u32) {
    // No title bar, no border.
    let f = make(hab, 0);
    let client = unsafe { WinWindowFromID(f, FID_CLIENT) };
    check("borderless: the client fills it", pos(client) == [0, 0, 400, 300]);
    let (r, at) = step(hab, "pmove", 0xf);
    check("borderless: moved, and there when WM_TRACKFRAME returns", r == 1 && at == [280, 240, 400, 300] && pos(f) == at);
    DOES.store(1, Relaxed);
    let (r, at) = step(hab, "psize", 4);
    check("borderless: sized to ptlMaxTrackSize", r == 1 && at == [280, 240, 500, 300]);
    DOES.store(0, Relaxed);
    let (r, at) = step(hab, "pesc", 0xf);
    check("borderless: Esc puts it back", r == 0 && at == [280, 240, 500, 300]);
    unsafe { WinSetSysValue(HWND_DESKTOP, 99, 0) };
    let (r, at) = step(hab, "poutline", 0xf);
    check("borderless: moved by an outline", r == 1 && at == [240, 220, 500, 300]);
    let (r, at) = step(hab, "pescline", 0xf);
    check("borderless: Esc with an outline", r == 0 && at == [240, 220, 500, 300]);
    unsafe {
        WinSetSysValue(HWND_DESKTOP, 99, 1);
        WinDestroyWindow(f);
    }
    // PM's own border and title bar, with a program's limits.
    let f = make(hab, 1 | 2 | 8);
    DOES.store(1, Relaxed);
    let last = |name: &str| {
        let was = pos(f);
        println!("pmxtest ready: {name}");
        for _ in 0..150 {
            pump_for(hab, 100);
            if pos(f) != was {
                break;
            }
        }
        pump_for(hab, 1500);
        pos(f)
    };
    let p = last("pcorner");
    check("a frame's corner: not under the limits", p == [200, 300, 300, 200]);
    let p = last("ptitle");
    check("a frame's title bar: moved", p == [260, 270, 300, 200]);
    unsafe { WinDestroyWindow(f) };
    pump(hab);
}
