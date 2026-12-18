//! System Setup's Touch object (WPTouch, `<WP_TOUCH>`), rs2's own
//! implementation of what IBM's TCP.DLL (the Touch Control Panel)
//! offers, studied in Ghidra with its .sym file:
//!
//! - an abstract object whose default view is its settings (IBM's
//!   wpclsQueryDefaultView returns OPEN_SETTINGS), not copied, with its
//!   own icon;
//! - three pages, as IBM's dialogs 1, 100 and 200: **Main** (the touch
//!   thresholds On screen, Button down and Button up, Sound feedback,
//!   the XY offset box), **Advanced** (click locking, the click-lock area
//!   and time, Mouse emulation) and **Hardware** (report rate, filters);
//!   each with Apply, Defaults, Reset and Help as IBM's: Apply hands the
//!   settings to the touch driver and keeps them, Defaults fills the page
//!   with TCP.DLL's defaults without applying them, Reset with the values
//!   the notebook opened with;
//! - a **Calibrate** item in its pop-up menu, which starts CALIBRAT.EXE
//!   (titled "Touch Calibration", as IBM's).
//!
//! IBM's keeps the settings in TOUCH.INI and hands them to TOUCH.SYS;
//! rs2's driver is the kernel's touch layer (`\DEV\TOUCH$`, the same
//! 26-byte structure) and the settings are kept in OS2.INI (`PM_Touch`
//! `Settings`, with CALIBRAT's `Calibration`), which the shell hands to
//! the kernel at each start (`apply_saved`). Where IBM's object says
//! "Touch Device Error" and opens nothing without a touch screen, rs2's
//! opens and says that no touch screen is connected (the settings are
//! still kept for when one is).

#![allow(static_mut_refs)]

use alloc::vec::Vec;

use crate::book;
use crate::classes_gen::m;
use crate::methods;
use crate::pm::*;
use crate::setup::{add_page, check, checked, radio};
use crate::som;
use crate::syssetup::{checkbox, group, push, text};
use crate::util::{prf_read, prf_write, HINI_USER};
use crate::wps::{self, Impl};

unsafe extern "C" {
    #[link_name = "PMWIN.822"]
    fn WinQueryPointerInfo(h: u32, pi: *mut u32) -> u32;
    #[link_name = "PMWIN.732"]
    fn WinDrawPointer(hps: u32, x: i32, y: i32, h: u32, fs: u32) -> u32;
    #[link_name = "PMGPI.517"]
    fn GpiSetColor(hps: u32, c: i32) -> u32;
    #[link_name = "PMGPI.404"]
    fn GpiMove(hps: u32, p: *const PointL) -> u32;
    #[link_name = "PMGPI.398"]
    fn GpiLine(hps: u32, p: *const PointL) -> i32;
    #[link_name = "PMGPI.356"]
    fn GpiBox(hps: u32, ctl: i32, p: *const PointL, h: i32, v: i32) -> i32;
}

// ---- The settings (TCP.DLL's 13 words) ----

const ON_SCREEN: usize = 0;
const BUTTON_UP: usize = 1;
const BUTTON_DOWN: usize = 2;
const LOCK_AREA: usize = 3;
const LOCK_TIME: usize = 4;
const LOCK_MODE: usize = 5;
const X_OFF: usize = 6;
const Y_OFF: usize = 7;
const FILTER: usize = 9;
const RATE: usize = 10;
const MOUSE_EMU: usize = 11;
const SOUND: usize = 12;

/// TCP.DLL's `def_tdd_settings`.
const DEFAULTS: [u16; 13] = [46, 80, 96, 300, 500, 2, 0, 0, 0, 0, 3, 1, 1];

const APP: &[u8] = b"PM_Touch";
const KEY_SETTINGS: &[u8] = b"Settings";
pub const KEY_CALIBRATION: &[u8] = b"Calibration";

fn to_bytes(s: &[u16; 13]) -> [u8; 26] {
    let mut b = [0u8; 26];
    for (i, v) in s.iter().enumerate() {
        b[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }
    b
}

fn from_bytes(b: &[u8]) -> Option<[u16; 13]> {
    if b.len() < 26 {
        return None;
    }
    let mut s = [0u16; 13];
    for (i, v) in s.iter_mut().enumerate() {
        *v = u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
    }
    Some(s)
}

/// DosDevIOCtl on `\DEV\TOUCH$`, category 0x81.
fn touch_ioctl(f: u32, params: &mut [u8], data: &mut [u8]) -> bool {
    let (mut h, mut act) = (0u32, 0u32);
    if unsafe { os2::DosOpen(b"\\DEV\\TOUCH$\0".as_ptr(), &mut h, &mut act, 0, 0, 1, 0x42, core::ptr::null_mut()) } != 0 {
        return false;
    }
    let (mut cbp, mut cbd) = (params.len() as u32, data.len() as u32);
    let ptr = |v: &mut [u8]| if v.is_empty() { core::ptr::null_mut() } else { v.as_mut_ptr() };
    let rc = unsafe { os2::DosDevIOCtl(h, 0x81, f, ptr(params), cbp, &mut cbp, ptr(data), cbd, &mut cbd) };
    unsafe { os2::DosClose(h) };
    rc == 0
}

/// The driver's settings (the saved ones, or the defaults, without it).
fn query() -> [u16; 13] {
    let mut d = [0u8; 26];
    if touch_ioctl(0x40, &mut [], &mut d) {
        if let Some(s) = from_bytes(&d) {
            return s;
        }
    }
    prf_read(HINI_USER, APP, KEY_SETTINGS).and_then(|b| from_bytes(&b)).unwrap_or(DEFAULTS)
}

/// Hand `s` to the driver and keep it.
fn apply(s: &[u16; 13]) -> bool {
    let mut p = to_bytes(s);
    let ok = touch_ioctl(0x41, &mut p, &mut []);
    prf_write(HINI_USER, APP, KEY_SETTINGS, Some(&p));
    ok
}

/// How many touch screens the driver has (TOUCH$ 0x44's last word).
fn devices() -> u32 {
    let mut d = [0u8; 16];
    if !touch_ioctl(0x44, &mut [], &mut d) {
        return 0;
    }
    u32::from_le_bytes([d[12], d[13], d[14], d[15]])
}

/// At the shell's start: the saved settings and calibration to the
/// driver.
pub fn apply_saved() {
    if let Some(mut b) = prf_read(HINI_USER, APP, KEY_SETTINGS).filter(|b| b.len() == 26) {
        touch_ioctl(0x41, &mut b, &mut []);
    }
    if let Some(mut b) = prf_read(HINI_USER, APP, KEY_CALIBRATION).filter(|b| b.len() == 24) {
        touch_ioctl(0x43, &mut b, &mut []);
    }
}

// ---- The notebook's values ----

/// What the pages show (shared by the three: Apply applies all of it),
/// and what the notebook opened with (Reset).
static mut PENDING: [u16; 13] = DEFAULTS;
static mut OPENED: [u16; 13] = DEFAULTS;
static mut OPEN_PAGES: u32 = 0;

fn pending() -> &'static mut [u16; 13] {
    unsafe { &mut PENDING }
}

fn page_opened() {
    unsafe {
        if OPEN_PAGES == 0 {
            OPENED = query();
            PENDING = OPENED;
        }
        OPEN_PAGES += 1;
    }
}

fn page_closed() {
    unsafe { OPEN_PAGES = OPEN_PAGES.saturating_sub(1) };
}

// ---- Controls ----

const WC_SCROLLBAR: u16 = 8;
const SBS_HORZ: u32 = 0;
const WM_HSCROLL: u32 = 0x0032;
const SBM_SETSCROLLBAR: u32 = 0x01a0;
const SB_LINELEFT: u32 = 1;
const SB_LINERIGHT: u32 = 2;
const SB_PAGELEFT: u32 = 3;
const SB_PAGERIGHT: u32 = 4;
const SB_SLIDERTRACK: u32 = 5;
const SB_SLIDERPOSITION: u32 = 6;
const WM_HITTEST: u32 = 0x000c;

fn scrollbar((x, y, cx): (i16, i16, i16), id: u16) -> Item {
    item(WC_SCROLLBAR, b"", WS_VISIBLE | WS_TABSTOP | WS_GROUP | SBS_HORZ, (x, y, cx, 9), id)
}

fn set_bar(h: u32, id: u16, v: u16, lo: u16, hi: u16) {
    unsafe { WinSendDlgItemMsg(h, id as u32, SBM_SETSCROLLBAR, v as u32, (lo as u32) | (hi as u32) << 16) };
}

fn set_num(h: u32, id: u16, t: alloc::string::String) {
    set_item_text(h, id as u32, t.as_bytes());
}

/// WM_HSCROLL's new value for a bar at `v` in lo..=hi.
fn scrolled(b: u32, v: u16, lo: u16, hi: u16, line: i32, page: i32) -> Option<u16> {
    let pos = (b & 0xffff) as i32;
    let n = match b >> 16 {
        SB_LINELEFT => v as i32 - line,
        SB_LINERIGHT => v as i32 + line,
        SB_PAGELEFT => v as i32 - page,
        SB_PAGERIGHT => v as i32 + page,
        SB_SLIDERTRACK | SB_SLIDERPOSITION => pos,
        _ => return None,
    };
    Some(n.clamp(lo as i32, hi as i32) as u16)
}

fn help(panel: u32) {
    crate::help::request(0, crate::help::LIBRARY, crate::help::HM_DISPLAY_HELP, panel, 0);
}

/// IBM's help panels (rs2's WPHELP.HLP keeps them under TCP.HLP's ids).
pub const PANEL_TOUCH: u32 = 0x1f3f;
const PANEL_MAIN: u32 = 0x1fa4;
const PANEL_ADVANCED: u32 = 0x1fa8;
const PANEL_HARDWARE: u32 = 0x1fab;

fn no_device_note(h: u32, id: u16) {
    if devices() == 0 {
        set_item_text(h, id as u32, b"No touch screen is connected.");
    }
}

// ---- Main (IBM's dialog 1) ----

const ID_OST: u16 = 257;
const ID_BDT: u16 = 258;
const ID_BUT: u16 = 259;
const ID_OST_T: u16 = 278;
const ID_BDT_T: u16 = 279;
const ID_BUT_T: u16 = 280;
const ID_SOUND: u16 = 283;
const ID_XY: u16 = 3;
const ID_APPLY: u16 = 4;
const ID_DEFAULTS: u16 = 5;
const ID_RESET: u16 = 6;
const ID_HELP: u16 = 104;
const ID_NOTE: u16 = 290;

/// (setting, bar, value text, range) as IBM's scroll bars.
const THRESHOLDS: [(usize, u16, u16, u16, u16); 3] =
    [(ON_SCREEN, ID_OST, ID_OST_T, 20, 200), (BUTTON_DOWN, ID_BDT, ID_BDT_T, 40, 220), (BUTTON_UP, ID_BUT, ID_BUT_T, 30, 210)];

fn main_fill(h: u32) {
    let s = pending();
    for (k, bar, t, lo, hi) in THRESHOLDS {
        let v = s[k].clamp(lo, hi);
        set_bar(h, bar, v, lo, hi);
        set_num(h, t, alloc::format!("{v}"));
    }
    check(h, ID_SOUND, s[SOUND] != 0);
    let xy = unsafe { WinWindowFromID(h, ID_XY as u32) };
    unsafe { WinInvalidateRect(xy, core::ptr::null(), 0) };
}

/// As IBM's: moving On screen pushes Button up and Button down above
/// it, Button up pushes Button down, and the reverse.
fn set_threshold(k: usize, v: u16) {
    let s = pending();
    s[k] = v;
    match k {
        ON_SCREEN => {
            s[BUTTON_UP] = s[BUTTON_UP].max(v + 10);
            s[BUTTON_DOWN] = s[BUTTON_DOWN].max(s[BUTTON_UP] + 10);
        }
        BUTTON_UP => {
            s[BUTTON_DOWN] = s[BUTTON_DOWN].max(v + 10);
            s[ON_SCREEN] = s[ON_SCREEN].min(v - 10);
        }
        _ => {
            s[BUTTON_UP] = s[BUTTON_UP].min(v - 10);
            s[ON_SCREEN] = s[ON_SCREEN].min(s[BUTTON_UP] - 10);
        }
    }
}

static mut XY_OLD: u32 = 0;

fn desktop_size() -> (i32, i32) {
    unsafe { (WinQuerySysValue(HWND_DESKTOP, 20).max(1), WinQuerySysValue(HWND_DESKTOP, 21).max(1)) }
}

/// The XY offset box: the pointer at its centre and the finger (a
/// cross) where it is relative to the pointer; a click puts the finger
/// there (IBM's TCPXYOffDlgProc).
extern "C" fn xy_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        // Statics let the mouse through to their owner.
        WM_HITTEST => 0,
        WM_BUTTON1DOWN => {
            let mut r = RectL::default();
            unsafe { WinQueryWindowRect(h, &mut r) };
            let (cx, cy) = (r.r / 2, r.t / 2);
            let (mx, my) = ((a & 0xffff) as i16 as i32, (a >> 16) as i16 as i32);
            let (w, hh) = desktop_size();
            let s = pending();
            s[X_OFF] = (-(((mx - cx) * 4095 + w / 2) / w)).clamp(-4095, 4095) as i16 as u16;
            s[Y_OFF] = (((my - cy) * 4095 + hh / 2) / hh).clamp(-4095, 4095) as i16 as u16;
            unsafe { WinInvalidateRect(h, core::ptr::null(), 0) };
            1
        }
        WM_PAINT => {
            let mut r = RectL::default();
            let hps = unsafe { WinBeginPaint(h, 0, core::ptr::null_mut()) };
            unsafe {
                WinQueryWindowRect(h, &mut r);
                // CLR_WHITE, then a black frame (DRO_OUTLINE).
                WinFillRect(hps, &r, -2);
                GpiSetColor(hps, -1);
                GpiMove(hps, &PointL { x: 0, y: 0 });
                GpiBox(hps, 2, &PointL { x: r.r - 1, y: r.t - 1 }, 0, 0);
            }
            let (cx, cy) = (r.r / 2, r.t / 2);
            let (w, hh) = desktop_size();
            let s = pending();
            let fx = (cx - (s[X_OFF] as i16 as i32) * w / 4095).clamp(2, r.r - 3);
            let fy = (cy + (s[Y_OFF] as i16 as i32) * hh / 4095).clamp(2, r.t - 3);
            unsafe {
                // The finger: a red cross.
                GpiSetColor(hps, 2);
                GpiMove(hps, &PointL { x: fx - 6, y: fy });
                GpiLine(hps, &PointL { x: fx + 6, y: fy });
                GpiMove(hps, &PointL { x: fx, y: fy - 6 });
                GpiLine(hps, &PointL { x: fx, y: fy + 6 });
                // The pointer, its tip (the arrow's hot spot, top left)
                // at the centre.
                let ptr = WinQuerySysPointer(HWND_DESKTOP, 1, 0);
                // POINTERINFO: fPointer, xHotspot, yHotspot, ...
                let mut pi = [0u32; 7];
                WinQueryPointerInfo(ptr, pi.as_mut_ptr());
                WinDrawPointer(hps, cx - pi[1] as i32, cy - pi[2] as i32, ptr, 0);
                WinEndPaint(hps);
            }
            0
        }
        _ => {
            let old: WndProc = unsafe { core::mem::transmute(XY_OLD as usize) };
            old(h, msg, a, b)
        }
    }
}

fn page_buttons(apply: u16, defaults: u16, reset: u16, help: u16) -> [Item; 4] {
    [push(b"~Apply", (4, 4), apply), push(b"~Defaults", (48, 4), defaults), push(b"~Reset", (92, 4), reset), push(b"~Help", (136, 4), help)]
}

/// Apply, Defaults, Reset for the words in `keys`; true when handled.
fn page_command(id: u16, ids: (u16, u16, u16), keys: &[usize]) -> bool {
    let s = pending();
    if id == ids.0 {
        apply(s);
        // What the driver keeps (it refuses settings out of range).
        unsafe { OPENED = query() };
    } else if id == ids.1 {
        for &k in keys {
            s[k] = DEFAULTS[k];
        }
    } else if id == ids.2 {
        for &k in keys {
            s[k] = unsafe { OPENED[k] };
        }
    } else {
        return false;
    }
    true
}

extern "C" fn main_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            unsafe { WinSetWindowULong(h, QWL_USER, b) };
            page_opened();
            let xy = unsafe { WinWindowFromID(h, ID_XY as u32) };
            let old = unsafe { WinSubclassWindow(xy, xy_proc) };
            unsafe { XY_OLD = old };
            main_fill(h);
            no_device_note(h, ID_NOTE);
            0
        }
        WM_HSCROLL => {
            let id = (a & 0xffff) as u16;
            if let Some(&(k, _, _, lo, hi)) = THRESHOLDS.iter().find(|t| t.1 == id) {
                if let Some(v) = scrolled(b, pending()[k], lo, hi, 1, 4) {
                    set_threshold(k, v);
                    main_fill(h);
                }
            }
            0
        }
        WM_CONTROL if (a & 0xffff) as u16 == ID_SOUND && a >> 16 == 1 => {
            pending()[SOUND] = checked(h, ID_SOUND) as u16;
            0
        }
        WM_COMMAND => {
            let id = (a & 0xffff) as u16;
            if id == ID_HELP {
                help(PANEL_MAIN);
            } else if page_command(id, (ID_APPLY, ID_DEFAULTS, ID_RESET), &[ON_SCREEN, BUTTON_UP, BUTTON_DOWN, X_OFF, Y_OFF, SOUND]) {
                main_fill(h);
            }
            0
        }
        WM_DESTROY => {
            page_closed();
            unsafe { WinDefDlgProc(h, msg, a, b) }
        }
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

fn add_main_page(o: usize, nb: u32) -> u32 {
    let mut items = alloc::vec![
        group(b"Touch thresholds", (4, 22, 128, 96)),
        book::label(b"On screen", (10, 98, 70)),
        text(b"", (96, 98, 30), ID_OST_T),
        scrollbar((10, 88, 116), ID_OST),
        book::label(b"Button down", (10, 74, 70)),
        text(b"", (96, 74, 30), ID_BDT_T),
        scrollbar((10, 64, 116), ID_BDT),
        book::label(b"Button up", (10, 50, 70)),
        text(b"", (96, 50, 30), ID_BUT_T),
        scrollbar((10, 40, 116), ID_BUT),
        book::label(b"Low", (10, 28, 30)),
        item(WC_STATIC, b"High", WS_VISIBLE | 0x0001 | 0x0200, (86, 28, 40, 8), 0xffff),
        checkbox(b"~Sound feedback", (138, 108, 96), ID_SOUND),
        group(b"XY offset", (138, 22, 96, 82)),
        // SS_FGNDFRAME; xy_proc draws it.
        item(WC_STATIC, b"", WS_VISIBLE | 0x0007, (146, 28, 80, 64), ID_XY),
        text(b"", (4, 20 - 9, 228), ID_NOTE),
    ];
    items.extend(page_buttons(ID_APPLY, ID_DEFAULTS, ID_RESET, ID_HELP));
    add_page(o, nb, main_proc, items, b"~Main\0")
}

// ---- Advanced (IBM's dialog 100) ----

const ID_LOCK_NONE: u16 = 269;
const ID_AREA: u16 = 273;
const ID_TIME: u16 = 275;
const ID_AREA_T: u16 = 281;
const ID_TIME_T: u16 = 282;
const ID_EMU: u16 = 284;
const ID_A_APPLY: u16 = 101;
const ID_A_DEFAULTS: u16 = 102;
const ID_A_RESET: u16 = 103;
const ID_A_HELP: u16 = 105;

fn advanced_fill(h: u32) {
    let s = pending();
    check(h, ID_LOCK_NONE + s[LOCK_MODE].min(2), true);
    let area = s[LOCK_AREA].min(410);
    set_bar(h, ID_AREA, area, 0, 410);
    set_num(h, ID_AREA_T, alloc::format!("{}.{}%", area as u32 * 100 / 4095, area as u32 * 1000 / 4095 % 10));
    let time = s[LOCK_TIME].min(1000);
    set_bar(h, ID_TIME, time, 0, 1000);
    set_num(h, ID_TIME_T, alloc::format!("{time} ms"));
    check(h, ID_EMU, s[MOUSE_EMU] != 0);
    let locking = s[LOCK_MODE] != 0;
    for id in [ID_AREA, ID_TIME] {
        crate::syssetup::enable(h, id, locking);
    }
}

extern "C" fn advanced_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            unsafe { WinSetWindowULong(h, QWL_USER, b) };
            page_opened();
            advanced_fill(h);
            0
        }
        WM_HSCROLL => {
            let s = pending();
            match (a & 0xffff) as u16 {
                ID_AREA => {
                    if let Some(v) = scrolled(b, s[LOCK_AREA], 0, 410, 1, 10) {
                        s[LOCK_AREA] = v;
                    }
                }
                ID_TIME => {
                    if let Some(v) = scrolled(b, s[LOCK_TIME], 0, 1000, 10, 40) {
                        s[LOCK_TIME] = v;
                    }
                }
                _ => return 0,
            }
            advanced_fill(h);
            0
        }
        WM_CONTROL if a >> 16 == 1 => {
            let id = (a & 0xffff) as u16;
            if (ID_LOCK_NONE..ID_LOCK_NONE + 3).contains(&id) && checked(h, id) {
                pending()[LOCK_MODE] = id - ID_LOCK_NONE;
                advanced_fill(h);
            } else if id == ID_EMU {
                pending()[MOUSE_EMU] = checked(h, ID_EMU) as u16;
            }
            0
        }
        WM_COMMAND => {
            let id = (a & 0xffff) as u16;
            if id == ID_A_HELP {
                help(PANEL_ADVANCED);
            } else if page_command(id, (ID_A_APPLY, ID_A_DEFAULTS, ID_A_RESET), &[LOCK_MODE, LOCK_AREA, LOCK_TIME, MOUSE_EMU]) {
                advanced_fill(h);
            }
            0
        }
        WM_DESTROY => {
            page_closed();
            unsafe { WinDefDlgProc(h, msg, a, b) }
        }
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

fn add_advanced_page(o: usize, nb: u32) -> u32 {
    let mut items = alloc::vec![
        group(b"Click locking", (4, 62, 104, 56)),
        radio(b"~No click locking", (10, 98, 96), ID_LOCK_NONE, true),
        radio(b"~Single click locking", (10, 86, 96), ID_LOCK_NONE + 1, false),
        radio(b"D~ouble click locking", (10, 74, 96), ID_LOCK_NONE + 2, false),
        book::label(b"Click lock area", (114, 108, 70)),
        text(b"", (190, 108, 44), ID_AREA_T),
        scrollbar((114, 98, 118), ID_AREA),
        book::label(b"Click lock time", (114, 84, 70)),
        text(b"", (190, 84, 44), ID_TIME_T),
        scrollbar((114, 74, 118), ID_TIME),
        book::label(b"Low", (114, 62, 30)),
        item(WC_STATIC, b"High", WS_VISIBLE | 0x0001 | 0x0200, (192, 62, 40, 8), 0xffff),
        checkbox(b"~Mouse emulation", (6, 44, 200), ID_EMU),
        book::label(b"Without mouse emulation touches do not move the", (6, 32, 228)),
        book::label(b"pointer.", (6, 24, 228)),
    ];
    items.extend(page_buttons(ID_A_APPLY, ID_A_DEFAULTS, ID_A_RESET, ID_A_HELP));
    add_page(o, nb, advanced_proc, items, b"~Advanced\0")
}

// ---- Hardware (IBM's dialog 200) ----

const ID_RATE_SLOW: u16 = 212;
const ID_FILTER_DEFAULT: u16 = 217;
const ID_H_APPLY: u16 = 208;
const ID_H_DEFAULTS: u16 = 209;
const ID_H_RESET: u16 = 210;
const ID_H_HELP: u16 = 106;

fn hardware_fill(h: u32) {
    let s = pending();
    check(h, ID_RATE_SLOW + s[RATE].min(3), true);
    check(h, ID_FILTER_DEFAULT + s[FILTER].min(3), true);
}

extern "C" fn hardware_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            unsafe { WinSetWindowULong(h, QWL_USER, b) };
            page_opened();
            hardware_fill(h);
            0
        }
        WM_CONTROL if a >> 16 == 1 => {
            let id = (a & 0xffff) as u16;
            if (ID_RATE_SLOW..ID_RATE_SLOW + 4).contains(&id) && checked(h, id) {
                pending()[RATE] = id - ID_RATE_SLOW;
            } else if (ID_FILTER_DEFAULT..ID_FILTER_DEFAULT + 4).contains(&id) && checked(h, id) {
                pending()[FILTER] = id - ID_FILTER_DEFAULT;
            }
            0
        }
        WM_COMMAND => {
            let id = (a & 0xffff) as u16;
            if id == ID_H_HELP {
                help(PANEL_HARDWARE);
            } else if page_command(id, (ID_H_APPLY, ID_H_DEFAULTS, ID_H_RESET), &[RATE, FILTER]) {
                hardware_fill(h);
            }
            0
        }
        WM_DESTROY => {
            page_closed();
            unsafe { WinDefDlgProc(h, msg, a, b) }
        }
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

fn add_hardware_page(o: usize, nb: u32) -> u32 {
    let mut items = alloc::vec![
        group(b"Report rate", (4, 52, 110, 66)),
        radio(b"S~low", (10, 98, 100), ID_RATE_SLOW, true),
        radio(b"M~edium", (10, 86, 100), ID_RATE_SLOW + 1, false),
        radio(b"~Fast", (10, 74, 100), ID_RATE_SLOW + 2, false),
        radio(b"~Rapid", (10, 62, 100), ID_RATE_SLOW + 3, false),
        group(b"Filters", (120, 52, 112, 66)),
        radio(b"~Default", (126, 98, 100), ID_FILTER_DEFAULT, true),
        radio(b"Sl~ow", (126, 86, 100), ID_FILTER_DEFAULT + 1, false),
        radio(b"Med~ium", (126, 74, 100), ID_FILTER_DEFAULT + 2, false),
        radio(b"F~ast", (126, 62, 100), ID_FILTER_DEFAULT + 3, false),
        book::label(b"Slower filters steady a pointer that shakes; a", (6, 38, 228)),
        book::label(b"slower report rate passes fewer motions a second.", (6, 28, 228)),
    ];
    items.extend(page_buttons(ID_H_APPLY, ID_H_DEFAULTS, ID_H_RESET, ID_H_HELP));
    add_page(o, nb, hardware_proc, items, b"~Hardware\0")
}

// ---- The object ----

/// Hardware, Advanced, then Main, each in front: Main comes first.
extern "C" fn touch_add_pages(o: usize, nb: u32) -> u32 {
    som::call_parent(wps::ccd("WPTouch"), wps::cd("WPObject"), m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    add_hardware_page(o, nb);
    add_advanced_page(o, nb);
    add_main_page(o, nb);
    1
}

/// rs2's id for Calibrate (IBM's is 0xdd, from TCP.DLL's menu).
const IDM_CALIBRATE: u32 = 0x7f40;

/// IBM's filter: no Create another, Window, Close, Print, Delete or Copy.
extern "C" fn touch_filter_menu(o: usize, flags: u32, cnr: u32, multi: u32) -> u32 {
    let f = som::call_parent(wps::ccd("WPTouch"), wps::cd("WPObject"), m::WPObject::wpFilterPopupMenu, &[o, flags as usize, cnr as usize, multi as usize]) as u32;
    f & 0xffff_fe52
}

extern "C" fn touch_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPTouch"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    let mi = MenuItem { pos: -1, style: 0x0001, attr: 0, id: IDM_CALIBRATE as u16, sub: 0, handle: 0 };
    let t = z(b"~Calibrate");
    send(menu, 0x0180, &mi as *const MenuItem as u32, t.as_ptr() as u32);
    1
}

/// CALIBRAT.EXE, as IBM's starts it ("-u": the user's calibration).
fn calibrate() {
    let boot = crate::install::boot_drive();
    let exe = alloc::format!("{}:\\OS2\\CALIBRAT.EXE", boot as char);
    crate::launch::start(exe.as_bytes(), b"-u", b"", b"Touch Calibration", 3);
}

extern "C" fn touch_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    if id == IDM_CALIBRATE {
        calibrate();
        return 1;
    }
    som::call_parent(wps::ccd("WPTouch"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32
}

extern "C" fn touch_default_view(_cls: usize) -> u32 {
    crate::obj::OPEN_SETTINGS
}

extern "C" fn touch_cls_style(cls: usize) -> u32 {
    let s = som::call_parent(wps::ccd("M_WPTouch"), wps::cd("M_WPObject"), m::M_WPObject::wpclsQueryStyle, &[cls]) as u32;
    s | crate::obj::OBJSTYLE_NOCOPY | 0x10
}

methods! {
    __m_touch_add_pages => touch_add_pages, 2;
    __m_touch_filter_menu => touch_filter_menu, 4;
    __m_touch_modify_menu => touch_modify_menu, 4;
    __m_touch_menu_selected => touch_menu_selected, 3;
    __m_touch_default_view => touch_default_view, 1;
    __m_touch_cls_style => touch_cls_style, 1;
}

pub fn impl_touch() -> Impl {
    Impl {
        data: 0,
        methods: Vec::new(),
        overrides: alloc::vec![
            ("wpAddSettingsPages", __m_touch_add_pages as usize),
            ("wpFilterPopupMenu", __m_touch_filter_menu as usize),
            ("wpModifyPopupMenu", __m_touch_modify_menu as usize),
            ("wpMenuItemSelected", __m_touch_menu_selected as usize),
            crate::pages::no_window_page_override(),
        ],
    }
}

pub fn impl_m_touch() -> Impl {
    let mut ov = crate::syssetup::meta_overrides();
    ov.push(("wpclsQueryDefaultView", __m_touch_default_view as usize));
    ov.push(("wpclsQueryStyle", __m_touch_cls_style as usize));
    Impl { data: 0, methods: Vec::new(), overrides: ov }
}
