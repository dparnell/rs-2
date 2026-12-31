//! Self-checks of the Presentation Manager features beyond the basics:
//! hooks (hooks.rs), DDE with another process (dde.rs) and through
//! PMDDEML (ddeml.rs), the registry
//! through Open32's calls (reg.rs) and the rest of it: the W calls, keys
//! that map their values (regx.rs), owner drawing (owner.rs),
//! presentation parameters (pres.rs), PMBIDI (bidi.rs), AVIO (avio.rs), lazy drag and
//! DrgDragFiles (drag.rs), a Windows program's Application Error
//! (win16.rs), what the Open Watcom installer needs (owatcom.rs). Each check
//! prints PASS or FAIL; the last line is "pmxtest done: N failure(s)"
//! and the exit code N. `PMXTEST CHILD` is the second process the system
//! hooks are checked in, `PMXTEST DDESERVER` the DDE server, `PMXTEST DDEMLSERVER` the
//! DDEML server (`PMXTEST DDEML` makes the DDEML checks only, `PMXTEST DDEW32`
//! those with a Win32 DDEML server, DDESRV32, `PMXTEST DDEW16` with a
//! Windows 3.x one, DDESRV16, `PMXTEST AVIO`
//! the AVIO ones, `PMXTEST PS` those of presentation spaces, ps.rs), `PMXTEST
//! REG` makes the registry checks only, `PMXTEST TRACK` those of moving and sizing with the mouse (track.rs); `PMXTEST RECORD` waits for three keys or clicks (typed by `xtask run --type`)
//! and reports what the journal record hook saw.

#![no_std]
#![no_main]

extern crate alloc;

use core::sync::atomic::{AtomicU32, Ordering};

use os2::*;

mod avio;
mod bidi;
mod dde;
mod ddeml;
mod drag;
mod hooks;
mod owatcom;
mod paint;
mod owner;
mod pm;
mod pres;
mod ps;
mod reg;
mod regx;
mod track;
mod win16;

use pm::*;

os2::entry!(main);

static FAILS: AtomicU32 = AtomicU32::new(0);

pub fn check(name: &str, ok: bool) {
    if ok {
        println!("PASS {name}");
    } else {
        FAILS.fetch_add(1, Ordering::Relaxed);
        println!("FAIL {name}");
    }
}

/// Dispatch what is waiting.
pub fn pump(hab: u32) {
    let mut m = QMsg::default();
    while unsafe { WinPeekMsg(hab, &mut m, 0, 0, 0, 1) } != 0 {
        unsafe { WinDispatchMsg(hab, &m) };
    }
}

/// Dispatch messages for about `ms` milliseconds.
pub fn pump_for(hab: u32, ms: u32) {
    for _ in 0..ms / 10 {
        pump(hab);
        unsafe { DosSleep(10) };
    }
    pump(hab);
}

extern "C" fn client_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    if let Some(r) = hooks::client_msg(h, msg, mp1, mp2) {
        return r;
    }
    if let Some(r) = dde::client_msg(h, msg, mp1, mp2) {
        return r;
    }
    if let Some(r) = owner::client_msg(h, msg, mp1, mp2) {
        return r;
    }
    if let Some(r) = pres::client_msg(h, msg, mp1, mp2) {
        return r;
    }
    if let Some(r) = drag::client_msg(h, msg, mp1, mp2) {
        return r;
    }
    unsafe { WinDefWindowProc(h, msg, mp1, mp2) }
}

/// `PMXTEST WINS`: the window tree (class, text, position, style), for
/// looking at what another program made (`WINS -dN PROGRAM` lists after N
/// seconds).
fn list_windows(parent: u32, depth: usize) {
    let e = unsafe { WinBeginEnumWindows(parent) };
    loop {
        let h = unsafe { WinGetNextWindow(e) };
        if h == 0 {
            break;
        }
        let mut class = [0u8; 32];
        let mut text = [0u8; 48];
        let mut swp = [0i32; 9];
        let n = unsafe { WinQueryClassName(h, 32, class.as_mut_ptr()) } as usize;
        let t = unsafe { WinQueryWindowText(h, 48, text.as_mut_ptr()) } as usize;
        unsafe { WinQueryWindowPos(h, swp.as_mut_ptr()) };
        let style = unsafe { WinQueryWindowULong(h, -2) };
        let id = unsafe { WinQueryWindowUShort(h, -1) };
        let owner = unsafe { owner::WinQueryWindow(h, 4) };
        let line = alloc::format!(
            "{:w$}{h:#x} {} id {id:#x} '{}' ({}, {}) {}x{} style {style:#x} owner {owner:#x}\0",
            "",
            core::str::from_utf8(&class[..n]).unwrap_or("?"),
            core::str::from_utf8(&text[..t]).unwrap_or("?"),
            swp[4],
            swp[3],
            swp[2],
            swp[1],
            w = depth * 2
        );
        // On the serial port too (PMXTEST may run from a command prompt).
        unsafe extern "C" {
            #[link_name = "RS2API.4"]
            fn Rs2DebugTrace(psz: *const u8) -> u32;
        }
        unsafe { Rs2DebugTrace(line.as_ptr()) };
        if depth < 5 {
            list_windows(h, depth + 1);
        }
    }
    unsafe { WinEndEnumWindows(e) };
}

unsafe extern "C" {
    #[link_name = "PMMERGE.5468"]
    fn WinSetDesktopWorkArea(desk: u32, r: *const RectL) -> u32;
    #[link_name = "PMMERGE.5469"]
    fn WinQueryDesktopWorkArea(desk: u32, r: *mut RectL) -> u32;
    #[link_name = "PMWIN.829"]
    fn WinQuerySysValue(desk: u32, i: i32) -> i32;
}

/// WinSetDesktopWorkArea (the WarpCenter's): maximized frames fill the
/// area, also the ones maximized before it changed; NULL gives the whole
/// screen back.
fn work_area_checks(frame: u32) {
    let (cx, cy) = unsafe { (WinQuerySysValue(HWND_DESKTOP, 20), WinQuerySysValue(HWND_DESKTOP, 21)) };
    let mut swp = [0i32; 9];
    // SWP_MAXIMIZE
    unsafe { WinSetWindowPos(frame, 0, 0, 0, 0, 0, 0x0800) };
    let top = |swp: &[i32; 9]| swp[3] + swp[1];
    let full = unsafe { WinQueryWindowPos(frame, swp.as_mut_ptr()) } != 0 && top(&swp) > cy;
    let area = RectL { left: 0, bottom: 0, right: cx, top: cy - 30 };
    let set = unsafe { WinSetDesktopWorkArea(HWND_DESKTOP, &area) } != 0;
    let mut q = RectL { left: -1, bottom: -1, right: -1, top: -1 };
    unsafe { WinQueryDesktopWorkArea(HWND_DESKTOP, &mut q) };
    unsafe { WinQueryWindowPos(frame, swp.as_mut_ptr()) };
    // The sizing border lies outside the area.
    let b = swp[3].abs();
    let fits = top(&swp) - b == cy - 30;
    unsafe { WinSetDesktopWorkArea(HWND_DESKTOP, core::ptr::null()) };
    let mut q2 = RectL { left: -1, bottom: -1, right: -1, top: -1 };
    unsafe { WinQueryDesktopWorkArea(HWND_DESKTOP, &mut q2) };
    unsafe { WinQueryWindowPos(frame, swp.as_mut_ptr()) };
    let back = top(&swp) > cy;
    // SWP_RESTORE
    unsafe { WinSetWindowPos(frame, 0, 0, 0, 0, 0, 0x1000) };
    check(
        "WinSetDesktopWorkArea: a maximized frame takes the area, WinQueryDesktopWorkArea gives it, NULL gives the screen back",
        full && set && (q.left, q.bottom, q.right, q.top) == (0, 0, cx, cy - 30) && fits && (q2.left, q2.bottom, q2.right, q2.top) == (0, 0, cx, cy) && back,
    );
}

/// WinEnableWindowUpdate sets WS_VISIBLE to its argument (IBM's PMWIN):
/// UltiMail creates its In-basket container without WS_VISIBLE and shows
/// it with WinEnableWindowUpdate(TRUE).
fn enable_update_checks(hab: u32, client: u32) {
    unsafe extern "C" {
        #[link_name = "PMWIN.736"]
        fn WinEnableWindowUpdate(h: u32, on: u32) -> u32;
        #[link_name = "PMWIN.775"]
        fn WinIsWindowVisible(h: u32) -> u32;
    }
    // WC_STATIC (SS_TEXT), not visible.
    let st = unsafe { WinCreateWindow(client, 0xffff_0005 as *const u8, b"hidden\0".as_ptr(), 0x0001, 10, 10, 80, 20, client, 3, 77, core::ptr::null(), core::ptr::null()) };
    let style = |h: u32| unsafe { WinQueryWindowULong(h, -2) } & 0x8000_0000;
    let hidden = style(st) == 0 && unsafe { WinIsWindowVisible(st) } == 0;
    let on = unsafe { WinEnableWindowUpdate(st, 1) } != 0;
    pump(hab);
    let shown = style(st) != 0 && unsafe { WinIsWindowVisible(st) } != 0;
    let off = unsafe { WinEnableWindowUpdate(st, 0) } != 0;
    let gone = style(st) == 0;
    unsafe { WinDestroyWindow(st) };
    check("WinEnableWindowUpdate: TRUE sets WS_VISIBLE (a window made without it shows), FALSE clears it", hidden && on && shown && off && gone);
}

fn main(s: &Startup) -> u32 {
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    let args: alloc::vec::Vec<u8> = s.args().iter().copied().skip_while(|&c| c == b' ').collect();
    unsafe { WinRegisterClass(hab, b"PmxTest\0".as_ptr(), client_proc, 0, 0) };
    // FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER, visible.
    let mut fcf = 1u32 | 2 | 8;
    let mut client = 0;
    let frame = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0x8000_0000, &mut fcf, b"PmxTest\0".as_ptr(), b"PM extras test\0".as_ptr(), 0, 0, 1, &mut client) };
    unsafe {
        WinSetWindowPos(frame, 3, 40, 40, 400, 300, 0x0001 | 0x0002 | 0x0008 | 0x0080);
        WinSetFocus(HWND_DESKTOP, client);
    }
    pump(hab);
    if args.is_empty() {
        // A frame that has the focus itself is its own QWL_HWNDFOCUSSAVE
        // (Borland's OWL walks up from it to the frame); its client, once
        // focused, is.
        let mut fcf2 = 1u32; // FCF_TITLEBAR, no client
        let mut none = 0;
        let f2 = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0x8000_0000, &mut fcf2, core::ptr::null(), b"No client\0".as_ptr(), 0, 0, 2, &mut none) };
        unsafe { WinSetFocus(HWND_DESKTOP, f2) };
        let own = unsafe { (WinQueryFocus(HWND_DESKTOP), WinQueryWindowULong(f2, 0x18)) };
        unsafe {
            WinDestroyWindow(f2);
            WinSetFocus(HWND_DESKTOP, client);
        }
        let cl = unsafe { WinQueryWindowULong(frame, 0x18) };
        check("QWL_HWNDFOCUSSAVE: a frame without a client that has the focus is its own; a frame's focused client", f2 != 0 && own == (f2, f2) && cl == client);
        // A frame that gets the focus back gives it to the window in it
        // that had it last, not to its client (a dialog's first field).
        let inner = unsafe { WinCreateWindow(client, 0xffff_0006 as *const u8, b"\0".as_ptr(), 0x8000_0000, 0, 0, 50, 20, client, 3, 77, core::ptr::null(), core::ptr::null()) };
        unsafe {
            WinSetFocus(HWND_DESKTOP, inner);
            WinSetFocus(HWND_DESKTOP, frame);
        }
        pump(hab);
        let back = unsafe { WinQueryFocus(HWND_DESKTOP) };
        unsafe {
            WinDestroyWindow(inner);
            WinSetFocus(HWND_DESKTOP, client);
        }
        check("a frame given the focus passes it to the window that had it last", inner != 0 && back == inner);
        // A click on an inactive frame's scroll bar activates the frame,
        // also when it has nothing to scroll (a VIO window's).
        unsafe extern "C" {
            #[link_name = "PMWIN.899"]
            fn WinWindowFromID(h: u32, id: u32) -> u32;
        }
        let mut fcf3 = 1u32 | 0x40; // FCF_TITLEBAR | FCF_VERTSCROLL
        let mut none = 0;
        let f3 = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0x8000_0000, &mut fcf3, core::ptr::null(), b"Scroll bar\0".as_ptr(), 0, 0, 3, &mut none) };
        unsafe { WinSetFocus(HWND_DESKTOP, client) };
        let before = unsafe { WinQueryActiveWindow(HWND_DESKTOP) };
        let sb = unsafe { WinWindowFromID(f3, 0x8006) }; // FID_VERTSCROLL
        unsafe { WinSendMsg(sb, 0x0071, 5 | 5 << 16, 0) }; // WM_BUTTON1DOWN
        let after = unsafe { WinQueryActiveWindow(HWND_DESKTOP) };
        unsafe {
            WinSendMsg(sb, 0x0072, 5 | 5 << 16, 0); // WM_BUTTON1UP
            WinDestroyWindow(f3);
            WinSetFocus(HWND_DESKTOP, client);
        }
        check(&alloc::format!("a click on an inactive frame's scroll bar with nothing to scroll activates the frame (scroll bar {sb:#x}, active {before:#x} then {after:#x}, frames {frame:#x} {f3:#x})"), sb != 0 && before == frame && after == f3);
    }
    if args.is_empty() {
        work_area_checks(frame);
        enable_update_checks(hab, client);
    }
    if args.starts_with(b"CHILD") {
        let r = hooks::child(hab, client);
        unsafe {
            WinDestroyWindow(frame);
            WinDestroyMsgQueue(hmq);
            WinTerminate(hab);
        }
        return r;
    }
    if args.starts_with(b"WINS") {
        // `PMXTEST WINS [-dSECONDS] PROGRAM`: start it first; list the
        // windows after SECONDS (15).
        let mut prog: alloc::vec::Vec<u8> = args[4..].iter().copied().skip_while(|&c| c == b' ').collect();
        let mut delay = 15u32;
        if prog.starts_with(b"-d") {
            let end = prog.iter().position(|&c| c == b' ').unwrap_or(prog.len());
            delay = core::str::from_utf8(&prog[2..end]).ok().and_then(|t| t.parse().ok()).unwrap_or(15);
            prog = prog[end..].iter().copied().skip_while(|&c| c == b' ').collect();
        }
        if !prog.is_empty() {
            let mut name = prog.clone();
            name.push(0);
            let mut a = prog.clone();
            a.extend_from_slice(b"\0\0");
            let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
            let rc = unsafe { DosExecPgm(core::ptr::null_mut(), 0, EXEC_ASYNC, a.as_ptr(), core::ptr::null(), &mut res, name.as_ptr()) };
            println!("started {}: {rc}", core::str::from_utf8(&prog).unwrap_or("?"));
        }
        unsafe { DosSleep(delay * 1000) };
        list_windows(HWND_DESKTOP, 0);
        return 0;
    }
    if args.starts_with(b"DDEMLSERVER") {
        let r = ddeml::server(hab);
        unsafe {
            WinDestroyWindow(frame);
            WinDestroyMsgQueue(hmq);
            WinTerminate(hab);
        }
        return r;
    }
    if args.starts_with(b"DDESERVER") {
        let r = dde::server(hab);
        unsafe {
            WinDestroyWindow(frame);
            WinDestroyMsgQueue(hmq);
            WinTerminate(hab);
        }
        return r;
    }
    if args.starts_with(b"RECORD") {
        hooks::record(hab, client);
    } else if args.starts_with(b"TRACK") {
        track::mouse(hab);
    } else if args.starts_with(b"PS") {
        ps::ps_checks(hab, client);
    } else if args.starts_with(b"AVIO") {
        avio::avio_checks(hab, client);
    } else if args.starts_with(b"DDEW32") {
        dde::w32_checks(hab, client, false);
    } else if args.starts_with(b"DDEW16") {
        dde::w32_checks(hab, client, true);
    } else if args.starts_with(b"DDEML") {
        ddeml::ddeml_checks(hab, client);
    } else if args.starts_with(b"REG") {
        reg::reg_checks();
        regx::regx_checks();
    } else {
        check("WinInitialize/WinCreateMsgQueue and a window", hab != 0 && hmq != 0 && client != 0);
        hooks::hook_checks(hab, hmq, client);
        dde::dde_checks(hab, client);
        ddeml::ddeml_checks(hab, client);
        reg::reg_checks();
        regx::regx_checks();
        owner::owner_checks(hab, client);
        pres::pres_checks(client);
        bidi::bidi_checks(client);
        avio::avio_checks(hab, client);
        ps::ps_checks(hab, client);
        drag::drag_checks(hab, client);
        win16::win16_checks(hab);
        owatcom::owatcom_checks(hab, hmq, client);
        paint::paint_checks(hab);
        track::checks(hab);
    }
    unsafe {
        WinDestroyWindow(frame);
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    let f = FAILS.load(Ordering::Relaxed);
    println!("pmxtest done: {f} failure(s)");
    f
}
