//! The full UI: a package's own dialogs (the Dialog, Control,
//! ControlEvent, ControlCondition and EventMapping tables) drawn as Win32
//! windows (docs/WIN32.md "Windows Installer").
//!
//! A dialog is one top-level window. Text, bitmaps, icons, lines, group
//! boxes and progress bars are painted by the dialog itself (text over a
//! banner bitmap is transparent without help from the controls); edits,
//! buttons, check boxes, radio buttons, lists and the scrolling licence
//! text are USER's controls. The window procedure only queues what the
//! controls report; the modal loop handles it with the session checked in
//! (never while USER is inside a call back to us).
//!
//! Sizes: an installer unit is 4/3 of a pixel (Windows Installer's 1/12
//! of a 12 point font's height at 96 DPI).

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use msi::host::*;
use msi::session::{ST_ABSENT, ST_LOCAL, ST_UNKNOWN};
use msi::{Record, Session};

use crate::host::Win32Host;
use crate::win::*;
use crate::*;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

/// MSG and PAINTSTRUCT: only USER looks in them.
type Msg = [usize; at(28, 48) / PTR];
const MSG0: Msg = [0; at(28, 48) / PTR];
type PaintStruct = [usize; at(64, 72) / PTR];

#[repr(C)]
struct WndClassW {
    style: u32,
    proc_: usize,
    cls_extra: i32,
    wnd_extra: i32,
    hinst: usize,
    icon: usize,
    cursor: usize,
    background: usize,
    menu: usize,
    name: *const u16,
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2MsiDialogProc")]
    fn __w32t_Rs2MsiDialogProc();
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.RegisterClassW"]
    fn RegisterClassW(wc: *const WndClassW) -> u32;
    #[link_name = "W32USER.CreateWindowExW"]
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: u32, menu: u32, hinst: usize, param: usize) -> u32;
    #[link_name = "W32USER.DestroyWindow"]
    fn DestroyWindow(h: u32) -> i32;
    #[link_name = "W32USER.DefWindowProcW"]
    fn DefWindowProcW(h: u32, m: u32, wp: usize, lp: usize) -> usize;
    #[link_name = "W32USER.GetMessageW"]
    fn GetMessageW(m: *mut Msg, h: u32, a: u32, b: u32) -> i32;
    #[link_name = "W32USER.PeekMessageW"]
    fn PeekMessageW(m: *mut Msg, h: u32, a: u32, b: u32, rm: u32) -> i32;
    #[link_name = "W32USER.MsgWaitForMultipleObjects"]
    fn MsgWaitForMultipleObjects(n: u32, hs: *const usize, all: i32, ms: u32, mask: u32) -> u32;
    #[link_name = "W32USER.TranslateMessage"]
    fn TranslateMessage(m: *const Msg) -> i32;
    #[link_name = "W32USER.DispatchMessageW"]
    fn DispatchMessageW(m: *const Msg) -> u32;
    #[link_name = "W32USER.IsDialogMessageW"]
    fn IsDialogMessageW(h: u32, m: *const Msg) -> i32;
    #[link_name = "W32USER.ShowWindow"]
    fn ShowWindow(h: u32, cmd: i32) -> i32;
    #[link_name = "W32USER.EnableWindow"]
    fn EnableWindow(h: u32, on: i32) -> i32;
    #[link_name = "W32USER.SetWindowTextW"]
    fn SetWindowTextW(h: u32, s: *const u16) -> i32;
    #[link_name = "W32USER.GetWindowTextW"]
    fn GetWindowTextW(h: u32, s: *mut u16, n: i32) -> i32;
    #[link_name = "W32USER.SendMessageW"]
    fn SendMessageW(h: u32, m: u32, wp: usize, lp: usize) -> usize;
    #[link_name = "W32USER.BeginPaint"]
    fn BeginPaint(h: u32, ps: *mut PaintStruct) -> u32;
    #[link_name = "W32USER.EndPaint"]
    fn EndPaint(h: u32, ps: *const PaintStruct) -> i32;
    #[link_name = "W32USER.InvalidateRect"]
    fn InvalidateRect(h: u32, r: *const Rect, erase: i32) -> i32;
    #[link_name = "W32USER.StretchDIBits"]
    fn StretchDIBits(hdc: u32, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const u8, bmi: *const u8, usage: u32, rop: u32) -> i32;
    #[link_name = "W32USER.CreateFontW"]
    fn CreateFontW(h: i32, w: i32, e: i32, o: i32, weight: i32, it: u32, ul: u32, so: u32, cs: u32, op: u32, cp: u32, q: u32, pitch: u32, face: *const u16) -> u32;
    #[link_name = "W32USER.SelectObject"]
    fn SelectObject(hdc: u32, o: u32) -> u32;
    #[link_name = "W32USER.DeleteObject"]
    fn DeleteObject(o: u32) -> i32;
    #[link_name = "W32USER.SetBkMode"]
    fn SetBkMode(hdc: u32, m: i32) -> i32;
    #[link_name = "W32USER.SetTextColor"]
    fn SetTextColor(hdc: u32, c: u32) -> u32;
    #[link_name = "W32USER.DrawTextW"]
    fn DrawTextW(hdc: u32, s: *const u16, n: i32, r: *mut Rect, fmt: u32) -> i32;
    #[link_name = "W32USER.FillRect"]
    fn FillRect(hdc: u32, r: *const Rect, br: u32) -> i32;
    #[link_name = "W32USER.FrameRect"]
    fn FrameRect(hdc: u32, r: *const Rect, br: u32) -> i32;
    #[link_name = "W32USER.GetSysColorBrush"]
    fn GetSysColorBrush(i: i32) -> u32;
    #[link_name = "W32USER.GetSysColor"]
    fn GetSysColor(i: i32) -> u32;
    #[link_name = "W32USER.CreateIconFromResourceEx"]
    fn CreateIconFromResourceEx(bits: *const u8, n: u32, icon: i32, ver: u32, w: i32, h: i32, fl: u32) -> u32;
    #[link_name = "W32USER.DrawIconEx"]
    fn DrawIconEx(hdc: u32, x: i32, y: i32, icon: u32, w: i32, h: i32, step: u32, br: u32, fl: u32) -> i32;
    #[link_name = "W32USER.GetWindowRect"]
    fn GetWindowRect(h: u32, r: *mut Rect) -> i32;
    #[link_name = "W32USER.SetWindowPos"]
    fn SetWindowPos(h: u32, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> i32;
    #[link_name = "W32USER.SetFocus"]
    fn SetFocus(h: u32) -> u32;
    #[link_name = "W32USER.AdjustWindowRectEx"]
    fn AdjustWindowRectEx(r: *mut Rect, style: u32, menu: i32, ex: u32) -> i32;
    #[link_name = "W32USER.CreatePen"]
    fn CreatePen(style: i32, w: i32, c: u32) -> u32;
    #[link_name = "W32USER.MoveToEx"]
    fn MoveToEx(hdc: u32, x: i32, y: i32, old: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.LineTo"]
    fn LineTo(hdc: u32, x: i32, y: i32) -> i32;
    #[link_name = "W32USER.SetForegroundWindow"]
    fn SetForegroundWindow(h: u32) -> i32;
    #[link_name = "W32USER.LoadCursorW"]
    fn LoadCursorW(h: usize, id: usize) -> u32;
    #[cfg(target_arch = "x86")]
    #[link_name = "W32USER.GetWindowLongW"]
    fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.GetWindowLongPtrW"]
    fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
    #[cfg(target_arch = "x86")]
    #[link_name = "W32USER.SetWindowLongW"]
    fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.SetWindowLongPtrW"]
    fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
}

const WM_CLOSE: u32 = 0x10;
const WM_PAINT: u32 = 0x0f;
const WM_ERASEBKGND: u32 = 0x14;
const WM_SETFONT: u32 = 0x30;
const WM_COMMAND: u32 = 0x111;
const WM_CTLCOLORSTATIC: u32 = 0x138;
const WM_CTLCOLORBTN: u32 = 0x135;
const DM_GETDEFID: u32 = 0x400;
const BM_SETCHECK: u32 = 0xf1;
const BM_GETCHECK: u32 = 0xf0;
const BM_SETSTYLE: u32 = 0xf4;
const EM_LIMITTEXT: u32 = 0xc5;
const LB_ADDSTRING: u32 = 0x180;
const LB_RESETCONTENT: u32 = 0x184;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const CB_ADDSTRING: u32 = 0x143;
const CB_RESETCONTENT: u32 = 0x14b;
const CB_SETCURSEL: u32 = 0x14e;
const CB_GETCURSEL: u32 = 0x147;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_EX_CLIENTEDGE: u32 = 0x200;

// Control attributes.
const A_VISIBLE: u32 = 0x1;
const A_ENABLED: u32 = 0x2;
const A_INDIRECT: u32 = 0x8;
const A_TRANSPARENT: u32 = 0x1_0000;
const A_NOPREFIX: u32 = 0x2_0000;
const A_NOWRAP: u32 = 0x4_0000;
const A_MULTILINE: u32 = 0x1_0000;
const A_PASSWORD: u32 = 0x20_0000;
const A_RIGHTALIGNED: u32 = 0x40;
const A_HASBORDER: u32 = 0x0100_0000;
const A_BITMAP: u32 = 0x4_0000;
const A_ICON: u32 = 0x8_0000;

// Dialog attributes.
const D_VISIBLE: u32 = 0x1;
const D_MODAL: u32 = 0x2;
const D_MINIMIZE: u32 = 0x4;
const D_KEEPMODELESS: u32 = 0x10;

/// Installer units to pixels.
fn px(v: i32) -> i32 {
    (v * 4 + 1) / 3
}

/// What ends a dialog's loop.
#[derive(Clone, Debug, PartialEq)]
enum End {
    Return,
    Exit,
    Retry,
    Ignore,
    New(String),
}

/// A control as the dialog keeps it.
struct Ctl {
    name: String,
    ty: String,
    r: Rect,
    attr: u32,
    /// The property it shows or sets (Indirect already followed).
    prop: String,
    /// The Text column, unformatted, without its style prefixes.
    text: String,
    /// The text shown (painted controls), formatted.
    shown: String,
    visible: bool,
    enabled: bool,
    /// The control's window (0 for painted ones).
    hwnd: u32,
    /// More windows: radio buttons, masked edit groups.
    parts: Vec<u32>,
    /// Values for parts / list items (radio values, list values, feature
    /// names, directory names).
    values: Vec<String>,
    /// Masked edit: each part's (kind, length); kind 0 for a literal.
    mask: Vec<(u8, usize)>,
    /// A picture: a BMP file's bytes, or an icon.
    bmp: Option<Vec<u8>>,
    icon: u32,
    /// Progress: done and total.
    progress: (u64, u64),
    /// Painted text: its style's font and colour.
    font: u32,
    color: Option<u32>,
}

struct Dlg {
    name: String,
    hwnd: u32,
    attr: u32,
    ctls: Vec<Ctl>,
    default: Option<usize>,
    cancel: Option<usize>,
    font: u32,
    /// Subscriptions: event -> (control index, attribute).
    subs: Vec<(String, usize, String)>,
    /// The progress the SetProgress subscribers show: ticks per
    /// ActionData, done, total.
    per_data: u64,
}

struct Ui {
    class: bool,
    rich: bool,
    /// Open dialogs, the modeless one (if any) first.
    open: Vec<*mut Dlg>,
    modeless: Option<*mut Dlg>,
    /// Control notifications not yet handled: (dialog window, id, code,
    /// the control's window).
    pending: Vec<(u32, u32, u32, u32)>,
    fonts: BTreeMap<String, u32>,
    /// Where the dialog a NewDialog event replaced was (its window's
    /// centre): the next one opens there, as Windows Installer does, not
    /// at its own HCentering/VCentering (Delphi 7's CustomerInformation
    /// has 0, which would put it at the screen's left edge).
    replaced: Option<(i32, i32)>,
}

static UI: Global<Ui> = Global::new(Ui { class: false, rich: false, open: Vec::new(), modeless: None, pending: Vec::new(), fonts: BTreeMap::new(), replaced: None });

fn with_se<R>(sid: u32, f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    STATE.with(|st| st.sessions.get_mut(&sid).and_then(|s| s.as_deref_mut()).map(f))
}

fn get(sid: u32, p: &str) -> String {
    with_se(sid, |se| se.get(p)).unwrap_or_default()
}

fn set(sid: u32, host: &mut Win32Host, p: &str, v: &str) {
    let hidden = with_se(sid, |se| se.get("MsiHiddenProperties").split(';').any(|h| h.trim() == p)).unwrap_or(false);
    set_quiet(sid, host, p, v, hidden);
}

/// Set a property; a hidden one (a serial number, a password) is not
/// written to the log.
fn set_quiet(sid: u32, host: &mut Win32Host, p: &str, v: &str, hidden: bool) {
    host.log(&format!("PROPERTY CHANGE: {} = '{}' (dialog)", p, if hidden && !v.is_empty() { "**********" } else { v }));
    with_se(sid, |se| se.set(p, v));
}

fn fmt(sid: u32, host: &Win32Host, t: &str) -> String {
    let h: &dyn Host = host;
    with_se(sid, |se| se.format(Some(h), t)).unwrap_or_default()
}

fn holds(sid: u32, host: &Win32Host, c: &str) -> bool {
    let c = c.trim();
    if c.is_empty() {
        return true;
    }
    let h: &dyn Host = host;
    with_se(sid, |se| se.holds(Some(h), c)).unwrap_or(false)
}

/// Rows of a table, each column's text (by column name), filtered.
fn rows(sid: u32, table: &str, keep: impl Fn(&msi::db::Row) -> bool) -> Vec<BTreeMap<String, String>> {
    with_se(sid, |se| {
        let Some(t) = se.db.table(table) else { return Vec::new() };
        let names: Vec<String> = t.cols.iter().map(|c| c.name.clone()).collect();
        se.db
            .rows(table)
            .filter(|r| keep(r))
            .map(|r| names.iter().map(|n| (n.clone(), r.get(n).to_text())).collect())
            .collect()
    })
    .unwrap_or_default()
}

fn col<'a>(r: &'a BTreeMap<String, String>, c: &str) -> &'a str {
    r.get(c).map(|s| s.as_str()).unwrap_or("")
}

fn int(r: &BTreeMap<String, String>, c: &str) -> i32 {
    col(r, c).parse().unwrap_or(0)
}

/// A Binary table stream's bytes.
fn binary(sid: u32, name: &str) -> Option<Vec<u8>> {
    with_se(sid, |se| {
        let r = se.db.rows("Binary").find(|r| r.s("Name") == name)?;
        se.db.stream(r.get("Data")).map(|d| d.to_vec())
    })
    .flatten()
}

/// Split the "{\Style}{&Style}{80}" prefixes off a text.
fn prefixes(t: &str) -> (String, u32, String) {
    let mut s = t;
    let (mut style, mut limit) = (String::new(), 0u32);
    while s.starts_with('{') {
        let Some(end) = s.find('}') else { break };
        let inner = &s[1..end];
        if let Some(n) = inner.strip_prefix('\\').or_else(|| inner.strip_prefix('&')) {
            style = n.to_string();
        } else if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
            limit = inner.parse().unwrap_or(0);
        } else {
            break;
        }
        s = &s[end + 1..];
    }
    (style, limit, s.to_string())
}

/// A text style's font (made once).
fn font(sid: u32, style: &str) -> u32 {
    if let Some(f) = UI.with(|u| u.fonts.get(style).copied()) {
        return f;
    }
    let r = rows(sid, "TextStyle", |r| r.s("TextStyle") == style);
    let (face, size, bits) = match r.first() {
        Some(r) => (col(r, "FaceName").to_string(), int(r, "Size"), int(r, "StyleBits") as u32),
        None => ("MS Sans Serif".to_string(), 8, 0),
    };
    let h = -((size.max(1) * 96 + 36) / 72);
    let f = unsafe { CreateFontW(h, 0, 0, 0, if bits & 1 != 0 { 700 } else { 400 }, bits >> 1 & 1, bits >> 2 & 1, bits >> 3 & 1, 0, 0, 0, 0, 0, wz(&face).as_ptr()) };
    UI.with(|u| u.fonts.insert(style.to_string(), f));
    f
}

fn style_color(sid: u32, style: &str) -> Option<u32> {
    if style.is_empty() {
        return None;
    }
    let r = rows(sid, "TextStyle", |r| r.s("TextStyle") == style);
    let c = r.first().map(|r| col(r, "Color").to_string())?;
    c.parse::<u32>().ok().filter(|&c| c != 0)
}

fn painted(ty: &str) -> bool {
    matches!(ty, "Text" | "Bitmap" | "Icon" | "Line" | "GroupBox" | "ProgressBar" | "Billboard")
}

fn class() {
    if UI.with(|u| core::mem::replace(&mut u.class, true)) {
        return;
    }
    let name = wz("RS2MsiDialog");
    let cursor = unsafe { LoadCursorW(0, 32512) };
    let wc = WndClassW {
        style: 0,
        proc_: __w32t_Rs2MsiDialogProc as *const () as usize,
        cls_extra: 0,
        wnd_extra: PTR as i32,
        hinst: HMOD.load(core::sync::atomic::Ordering::Relaxed) as usize,
        icon: 0,
        cursor: handle(cursor),
        background: 0,
        menu: 0,
        name: name.as_ptr(),
    };
    unsafe { RegisterClassW(&wc) };
    core::mem::forget(name);
}

/// A dialog behind its pointer (only ever used on the UI thread, never
/// across a call that sends to the dialog's own window).
fn dl<'a>(p: *mut Dlg) -> &'a mut Dlg {
    unsafe { &mut *p }
}

fn dlg_of(h: u32) -> *mut Dlg {
    unsafe { GetWindowLongPtrW(h, 0) as *mut Dlg }
}

/// The dialogs' window procedure (registered through its stack-aligning
/// thunk, __w32t_Rs2MsiDialogProc).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2MsiDialogProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    match m {
        WM_COMMAND => {
            UI.with(|u| u.pending.push((h, wp as u32 & 0xffff, wp as u32 >> 16, lp as u32)));
            0
        }
        WM_CLOSE => {
            UI.with(|u| u.pending.push((h, 2, 0, 0)));
            0
        }
        DM_GETDEFID => {
            let d = dlg_of(h);
            if d.is_null() {
                return 0;
            }
            match dl(d).default {
                Some(i) => 0x534b_0000 | (1000 + i),
                None => 0,
            }
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = [0usize; at(64, 72) / PTR];
            let hdc = unsafe { BeginPaint(h, &mut ps) };
            let d = dlg_of(h);
            if !d.is_null() {
                paint(dl(d), hdc);
            }
            unsafe { EndPaint(h, &ps) };
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            unsafe { SetBkMode(wp as u32, 1) };
            handle(unsafe { GetSysColorBrush(15) })
        }
        _ => unsafe { DefWindowProcW(h, m, wp, lp) },
    }
}

fn paint(d: &Dlg, hdc: u32) {
    let all = Rect { l: 0, t: 0, r: 4000, b: 4000 };
    unsafe { FillRect(hdc, &all, GetSysColorBrush(15)) };
    // Pictures first, then lines and frames, then text. Within a kind
    // the Control table's later rows first: Windows Installer's earlier
    // controls lie on top (Office 2000's CornerGraphic over its WhiteBar).
    for pass in 0..3 {
        for c in d.ctls.iter().rev() {
            if !c.visible || !painted(&c.ty) {
                continue;
            }
            let p = match c.ty.as_str() {
                "Bitmap" | "Icon" => 0,
                "Line" | "GroupBox" | "ProgressBar" => 1,
                _ => 2,
            };
            if p != pass {
                continue;
            }
            match c.ty.as_str() {
                "Bitmap" => {
                    if let Some(b) = &c.bmp {
                        draw_bmp(hdc, b, &c.r);
                    }
                }
                "Icon" => {
                    if c.icon != 0 {
                        unsafe { DrawIconEx(hdc, c.r.l, c.r.t, c.icon, c.r.r - c.r.l, c.r.b - c.r.t, 0, 0, 3) };
                    }
                }
                "Line" => {
                    let y = c.r.t;
                    let dark = unsafe { CreatePen(0, 1, GetSysColor(16)) };
                    let light = unsafe { CreatePen(0, 1, GetSysColor(20)) };
                    let old = unsafe { SelectObject(hdc, dark) };
                    unsafe {
                        MoveToEx(hdc, c.r.l, y, core::ptr::null_mut());
                        LineTo(hdc, c.r.r, y);
                        SelectObject(hdc, light);
                        MoveToEx(hdc, c.r.l, y + 1, core::ptr::null_mut());
                        LineTo(hdc, c.r.r, y + 1);
                        SelectObject(hdc, old);
                        DeleteObject(dark);
                        DeleteObject(light);
                    }
                }
                "GroupBox" => {
                    let mut r = c.r;
                    r.t += 6;
                    unsafe { FrameRect(hdc, &r, GetSysColorBrush(16)) };
                    if !c.shown.is_empty() {
                        let f = unsafe { SelectObject(hdc, d.font) };
                        let w = wz(&c.shown);
                        let mut tr = Rect { l: c.r.l + 8, t: c.r.t, r: c.r.r - 8, b: c.r.t + 14 };
                        let mut m = tr;
                        unsafe {
                            DrawTextW(hdc, w.as_ptr(), -1, &mut m, 0x400 | 0x20); // DT_CALCRECT | DT_SINGLELINE
                            m.l -= 2;
                            m.r += 2;
                            FillRect(hdc, &m, GetSysColorBrush(15));
                            SetBkMode(hdc, 1);
                            SetTextColor(hdc, GetSysColor(18));
                            DrawTextW(hdc, w.as_ptr(), -1, &mut tr, 0x20);
                            SelectObject(hdc, f);
                        }
                    }
                }
                "ProgressBar" => {
                    let r = c.r;
                    unsafe { FrameRect(hdc, &r, GetSysColorBrush(16)) };
                    let (done, total) = c.progress;
                    if total > 0 {
                        let w = ((r.r - r.l - 2) as u64 * done.min(total) / total) as i32;
                        let fill = Rect { l: r.l + 1, t: r.t + 1, r: r.l + 1 + w, b: r.b - 1 };
                        unsafe { FillRect(hdc, &fill, GetSysColorBrush(13)) };
                    }
                }
                "Text" => {
                    let f = if c.font != 0 { c.font } else { d.font };
                    let old = unsafe { SelectObject(hdc, f) };
                    let mut r = c.r;
                    if c.attr & A_TRANSPARENT == 0 {
                        unsafe { FillRect(hdc, &r, GetSysColorBrush(15)) };
                    }
                    let color = if !c.enabled { unsafe { GetSysColor(17) } } else { c.color.unwrap_or(unsafe { GetSysColor(18) }) };
                    let mut flags = if c.attr & A_NOWRAP != 0 { 0x20 } else { 0x10 }; // DT_SINGLELINE / DT_WORDBREAK
                    if c.attr & A_NOPREFIX != 0 {
                        flags |= 0x800;
                    }
                    if c.attr & A_RIGHTALIGNED != 0 {
                        flags |= 2;
                    }
                    let w = wz(&c.shown);
                    unsafe {
                        SetBkMode(hdc, 1);
                        SetTextColor(hdc, color);
                        DrawTextW(hdc, w.as_ptr(), -1, &mut r, flags);
                        SelectObject(hdc, old);
                    }
                }
                _ => {}
            }
        }
    }
}

fn draw_bmp(hdc: u32, b: &[u8], r: &Rect) {
    if b.len() < 54 || &b[..2] != b"BM" {
        return;
    }
    let off = u32::from_le_bytes([b[10], b[11], b[12], b[13]]) as usize;
    let w = i32::from_le_bytes([b[18], b[19], b[20], b[21]]);
    let h = i32::from_le_bytes([b[22], b[23], b[24], b[25]]).abs();
    if off >= b.len() {
        return;
    }
    unsafe { StretchDIBits(hdc, r.l, r.t, r.r - r.l, r.b - r.t, 0, 0, w, h, b[off..].as_ptr(), b[14..].as_ptr(), 0, 0x00cc_0020) };
}

/// An icon from an .ico file's bytes, the image nearest `size`.
fn icon_from(b: &[u8], size: i32) -> u32 {
    if b.len() < 6 {
        return 0;
    }
    let n = u16::from_le_bytes([b[4], b[5]]) as usize;
    let mut best: Option<(i32, usize, usize)> = None;
    for i in 0..n {
        let e = 6 + i * 16;
        if e + 16 > b.len() {
            break;
        }
        let w = if b[e] == 0 { 256 } else { b[e] as i32 };
        let len = u32::from_le_bytes([b[e + 8], b[e + 9], b[e + 10], b[e + 11]]) as usize;
        let off = u32::from_le_bytes([b[e + 12], b[e + 13], b[e + 14], b[e + 15]]) as usize;
        let d = (w - size).abs();
        if best.is_none_or(|(bd, _, _)| d < bd) && off + len <= b.len() {
            best = Some((d, off, len));
        }
    }
    let Some((_, off, len)) = best else { return 0 };
    unsafe { CreateIconFromResourceEx(b[off..].as_ptr(), len as u32, 1, 0x30000, size, size, 0) }
}

fn win_text(h: u32) -> String {
    let mut b = [0u16; 1024];
    let n = unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

fn child(ex: u32, class: &str, text: &str, style: u32, r: &Rect, parent: u32, id: u32, font: u32) -> u32 {
    let h = unsafe { CreateWindowExW(ex, wz(class).as_ptr(), wz(text).as_ptr(), WS_CHILD | style, r.l, r.t, r.r - r.l, r.b - r.t, parent, id, HMOD.load(core::sync::atomic::Ordering::Relaxed) as usize, 0) };
    if h != 0 && font != 0 {
        unsafe { SendMessageW(h, WM_SETFONT, handle(font), 0) };
    }
    h
}

/// The directory a path control shows: a directory property's target
/// path, else the property's value.
fn dir_value(sid: u32, prop: &str) -> String {
    with_se(sid, |se| {
        let v = se.get(prop);
        if !v.is_empty() {
            return v;
        }
        se.dirs.get(prop).map(|d| d.0.clone()).unwrap_or_default()
    })
    .unwrap_or_default()
}

/// Features in display order with their depth.
fn feature_list(sid: u32) -> Vec<(String, usize, String, String)> {
    let all = rows(sid, "Feature", |_| true);
    let mut out = Vec::new();
    fn walk(all: &[BTreeMap<String, String>], parent: &str, depth: usize, out: &mut Vec<(String, usize, String, String)>) {
        let mut kids: Vec<&BTreeMap<String, String>> = all.iter().filter(|r| col(r, "Feature_Parent") == parent && int(r, "Display") != 0).collect();
        kids.sort_by_key(|r| int(r, "Display"));
        for k in kids {
            let name = col(k, "Feature").to_string();
            out.push((name.clone(), depth, col(k, "Title").to_string(), col(k, "Description").to_string()));
            if depth < 8 {
                walk(all, &name, depth + 1, out);
            }
        }
    }
    walk(&all, "", 0, &mut out);
    out
}

fn feature_on(sid: u32, f: &str) -> bool {
    with_se(sid, |se| se.features.get(f).is_some_and(|x| x.action == ST_LOCAL || (x.action == ST_UNKNOWN && x.installed == ST_LOCAL))).unwrap_or(false)
}

/// Set a feature (and the features under it) to go local or away.
fn set_feature(sid: u32, f: &str, on: bool) {
    with_se(sid, |se| {
        let mut todo = alloc::vec![f.to_string()];
        while let Some(n) = todo.pop() {
            if let Some(x) = se.features.get_mut(&n) {
                x.action = if on { ST_LOCAL } else { ST_ABSENT };
            }
            for (k, v) in se.features.iter() {
                if v.parent == n {
                    todo.push(k.clone());
                }
            }
        }
    });
}

/// The drives a VolumeSelectCombo lists ("C:\\"...): its attributes
/// pick the kinds (msidbControlAttributesRemovableVolume 0x10000, Fixed
/// 0x20000, Remote 0x40000, CDROM 0x80000, RAMDisk 0x100000, Floppy
/// 0x200000); none of them: fixed drives.
fn volumes(attr: u32) -> Vec<String> {
    let kinds = if attr & 0x3f_0000 == 0 { 0x2_0000 } else { attr & 0x3f_0000 };
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for n in 0..26u32 {
        if mask & 1 << n == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + n as u8) as char);
        // DRIVE_REMOVABLE 2, FIXED 3, REMOTE 4, CDROM 5, RAMDISK 6;
        // A: and B: are the floppies.
        let bit = match unsafe { GetDriveTypeW(wz(&root).as_ptr()) } {
            2 if n < 2 => 0x20_0000,
            2 => 0x1_0000,
            3 => 0x2_0000,
            4 => 0x4_0000,
            5 => 0x8_0000,
            6 => 0x10_0000,
            _ => 0,
        };
        if kinds & bit != 0 {
            out.push(root);
        }
    }
    out
}

fn subdirs(path: &str) -> Vec<String> {
    let mut out: Vec<String> = list_dir(path).into_iter().filter(|e| e.1).map(|e| e.0).collect();
    out.sort();
    out
}

/// Build a dialog's window and controls.
fn build(sid: u32, name: &str, host: &mut Win32Host, owner: u32) -> Option<*mut Dlg> {
    class();
    let drow = rows(sid, "Dialog", |r| r.s("Dialog") == name).into_iter().next()?;
    let attr = int(&drow, "Attributes") as u32;
    let (w, h) = (px(int(&drow, "Width")), px(int(&drow, "Height")));
    let title = fmt(sid, host, col(&drow, "Title"));
    let deffont_style = get(sid, "DefaultUIFont");
    let dfont = font(sid, &deffont_style);
    let style = 0x8000_0000 | 0x00c0_0000 | 0x0008_0000 | 0x0200_0000 | if attr & D_MINIMIZE != 0 { 0x0002_0000 } else { 0 };
    let mut wr = Rect { l: 0, t: 0, r: w, b: h };
    unsafe { AdjustWindowRectEx(&mut wr, style, 0, 0) };
    let (ww, wh) = (wr.r - wr.l, wr.b - wr.t);
    let (sw, sh) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
    let (x, y) = match UI.with(|u| u.replaced.take()) {
        Some((cx, cy)) => ((cx - ww / 2).clamp(0, (sw - ww).max(0)), (cy - wh / 2).clamp(0, (sh - wh).max(0))),
        None => ((sw - ww).max(0) * int(&drow, "HCentering").clamp(0, 100) / 100, (sh - wh).max(0) * int(&drow, "VCentering").clamp(0, 100) / 100),
    };
    let hwnd = unsafe { CreateWindowExW(0, wz("RS2MsiDialog").as_ptr(), wz(&title).as_ptr(), style, x, y, ww, wh, owner, 0, HMOD.load(core::sync::atomic::Ordering::Relaxed) as usize, 0) };
    if hwnd == 0 {
        host.log(&format!("dialog {}: no window", name));
        return None;
    }
    let mut d = Box::new(Dlg { name: name.to_string(), hwnd, attr, ctls: Vec::new(), default: None, cancel: None, font: dfont, subs: Vec::new(), per_data: 0 });
    let cdef = col(&drow, "Control_Default").to_string();
    let ccan = col(&drow, "Control_Cancel").to_string();
    let cfirst = col(&drow, "Control_First").to_string();
    let crows = rows(sid, "Control", |r| r.s("Dialog_") == name);
    for (i, r) in crows.iter().enumerate() {
        let ty = col(r, "Type").to_string();
        let cattr = int(r, "Attributes") as u32;
        let (cx, cy) = (px(int(r, "X")), px(int(r, "Y")));
        let rect = Rect { l: cx, t: cy, r: cx + px(int(r, "Width")), b: cy + px(int(r, "Height")) };
        let mut prop = col(r, "Property").to_string();
        if cattr & A_INDIRECT != 0 && !prop.is_empty() {
            prop = get(sid, &prop);
        }
        let (style, limit, text) = prefixes(col(r, "Text"));
        let cname = col(r, "Control").to_string();
        let id = 1000 + i as u32;
        let visible = cattr & A_VISIBLE != 0;
        let enabled = cattr & A_ENABLED != 0 || ty == "Text" || ty == "Bitmap" || ty == "Line";
        let vis = if visible { WS_VISIBLE } else { 0 };
        let dis = if enabled { 0 } else { WS_DISABLED };
        let cfont = if style.is_empty() { dfont } else { font(sid, &style) };
        let mut c = Ctl { name: cname.clone(), ty: ty.clone(), r: rect, attr: cattr, prop: prop.clone(), text: text.clone(), shown: String::new(), visible, enabled, hwnd: 0, parts: Vec::new(), values: Vec::new(), mask: Vec::new(), bmp: None, icon: 0, progress: (0, 0), font: 0, color: None };
        match ty.as_str() {
            "Text" => {
                c.shown = fmt(sid, host, &text);
                c.font = cfont;
                c.color = style_color(sid, &style);
            }
            "GroupBox" => c.shown = fmt(sid, host, &text),
            "Bitmap" => c.bmp = binary(sid, &fmt(sid, host, &text)),
            "Icon" => {
                if let Some(b) = binary(sid, &fmt(sid, host, &text)) {
                    c.icon = icon_from(&b, rect.r - rect.l);
                }
            }
            "PushButton" => {
                let def = cname == cdef;
                let mut bs = if def { 1 } else { 0 };
                let label = if cattr & (A_BITMAP | A_ICON) != 0 { String::new() } else { fmt(sid, host, &text) };
                if cattr & A_ICON != 0 {
                    bs |= 0x40; // BS_ICON
                }
                c.hwnd = child(0, "BUTTON", &label, bs | WS_TABSTOP | vis | dis, &rect, hwnd, id, cfont);
                if cattr & A_ICON != 0 {
                    if let Some(b) = binary(sid, &fmt(sid, host, &text)) {
                        let ic = icon_from(&b, 16);
                        unsafe { SendMessageW(c.hwnd, 0xf7, 1, handle(ic)) }; // BM_SETIMAGE, IMAGE_ICON
                    }
                }
            }
            "CheckBox" => {
                let label = fmt(sid, host, &text);
                c.hwnd = child(0, "BUTTON", &label, 3 | WS_TABSTOP | vis | dis, &rect, hwnd, id, cfont);
                let v = rows(sid, "CheckBox", |r| r.s("Property") == prop);
                c.values.push(v.first().map(|r| col(r, "Value").to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "1".into()));
            }
            "Edit" | "PathEdit" => {
                let mut s = 0x80 | WS_TABSTOP | vis | dis; // ES_AUTOHSCROLL
                if ty == "Edit" && cattr & A_MULTILINE != 0 {
                    s |= 4 | 0x1000 | 0x40 | WS_VSCROLL;
                }
                if cattr & A_PASSWORD != 0 {
                    s |= 0x20;
                }
                c.hwnd = child(WS_EX_CLIENTEDGE, "EDIT", "", s, &rect, hwnd, id, cfont);
                if limit > 0 {
                    unsafe { SendMessageW(c.hwnd, EM_LIMITTEXT, limit as usize, 0) };
                }
            }
            "MaskedEdit" => {
                // Only what lies between '<' and '>' shows (Office 2000's
                // PIDTemplate is "12345<````=````=...`````>@@@@@": a hidden
                // prefix, random digits after). '=' is one more character
                // of the group before it, ending that group; a hyphen is
                // drawn between the two boxes.
                let tmpl = fmt(sid, host, &text);
                let inner = match tmpl.find('<') {
                    Some(a) => &tmpl[a + 1..],
                    None => &tmpl[..],
                };
                let inner = inner.find('>').map_or(inner, |b| &inner[..b]);
                let chars: Vec<char> = inner.chars().collect();
                let input = |k: char| matches!(k, '#' | '%' | '?' | '^' | '&' | '`');
                // The groups: (kind, length, literal text, hyphen after).
                let mut groups: Vec<(char, usize, String, bool)> = Vec::new();
                let mut i = 0;
                while i < chars.len() {
                    let k = chars[i];
                    let mut j = i;
                    while j < chars.len() && chars[j] == k {
                        j += 1;
                    }
                    if input(k) {
                        let ends = chars.get(j) == Some(&'=');
                        groups.push((k, j - i + ends as usize, String::new(), ends));
                        j += ends as usize;
                    } else {
                        groups.push(('\0', j - i, chars[i..j].iter().collect(), false));
                    }
                    i = j;
                }
                let units: usize = groups.iter().map(|g| g.1 + g.3 as usize).sum();
                let total = units.max(1) as i32;
                let mut x = rect.l;
                for (k, n, lit, hyphen) in groups {
                    let wpx = (rect.r - rect.l) * n as i32 / total;
                    let pr = Rect { l: x, t: rect.t, r: x + wpx, b: rect.b };
                    if k != '\0' {
                        let eh = child(WS_EX_CLIENTEDGE, "EDIT", "", 0x80 | WS_TABSTOP | vis | dis | if k == '^' || k == '`' { 8 } else { 0 }, &pr, hwnd, id, cfont);
                        unsafe { SendMessageW(eh, EM_LIMITTEXT, n, 0) };
                        c.parts.push(eh);
                        c.mask.push((k as u8, n));
                    } else {
                        let sh = child(0, "STATIC", &lit, 1 | vis, &pr, hwnd, 0xffff, cfont); // SS_CENTER
                        c.parts.push(sh);
                        c.mask.push((0, n));
                        c.values.push(lit);
                    }
                    x += wpx;
                    if hyphen {
                        let w = (rect.r - rect.l) / total;
                        let hr = Rect { l: x, t: rect.t, r: x + w, b: rect.b };
                        let sh = child(0, "STATIC", "-", 1 | vis, &hr, hwnd, 0xffff, cfont);
                        c.parts.push(sh);
                        c.mask.push((0, 0));
                        c.values.push(String::new());
                        x += w;
                    }
                }
            }
            "RadioButtonGroup" => {
                if cattr & A_HASBORDER != 0 {
                    c.ty = "RadioButtonGroup".into();
                }
                let mut btns = rows(sid, "RadioButton", |r| r.s("Property") == prop);
                btns.sort_by_key(|r| int(r, "Order"));
                for (k, b) in btns.iter().enumerate() {
                    let (bx, by) = (rect.l + px(int(b, "X")), rect.t + px(int(b, "Y")));
                    let br = Rect { l: bx, t: by, r: bx + px(int(b, "Width")), b: by + px(int(b, "Height")) };
                    let (bstyle, _, btext) = prefixes(col(b, "Text"));
                    let bfont = if bstyle.is_empty() { cfont } else { font(sid, &bstyle) };
                    let g = if k == 0 { WS_GROUP | WS_TABSTOP } else { 0 };
                    let bh = child(0, "BUTTON", &fmt(sid, host, &btext), 9 | g | vis | dis, &br, hwnd, id, bfont);
                    c.parts.push(bh);
                    c.values.push(col(b, "Value").to_string());
                }
            }
            "ScrollableText" => {
                if !UI.with(|u| core::mem::replace(&mut u.rich, true)) {
                    unsafe { LoadLibraryW(wz("RICHED20.DLL").as_ptr()) };
                }
                c.hwnd = child(WS_EX_CLIENTEDGE, "RichEdit20W", "", 4 | 0x800 | 0x40 | WS_VSCROLL | WS_TABSTOP | vis, &rect, hwnd, id, cfont);
                let raw = col(r, "Text").to_string();
                unsafe { SetWindowTextW(c.hwnd, wz(&raw).as_ptr()) };
            }
            "ListBox" | "ComboBox" | "ListView" => {
                let table = if ty == "ComboBox" { "ComboBox" } else if ty == "ListView" { "ListView" } else { "ListBox" };
                let combo = ty == "ComboBox";
                c.hwnd = if combo {
                    child(0, "COMBOBOX", "", 3 | WS_VSCROLL | WS_TABSTOP | vis | dis, &Rect { b: rect.b + 150, ..rect }, hwnd, id, cfont)
                } else {
                    child(WS_EX_CLIENTEDGE, "LISTBOX", "", 1 | WS_VSCROLL | WS_TABSTOP | vis | dis, &rect, hwnd, id, cfont)
                };
                let mut items = rows(sid, table, |r| r.s("Property") == prop);
                items.sort_by_key(|r| int(r, "Order"));
                for it in &items {
                    let t = fmt(sid, host, if col(it, "Text").is_empty() { col(it, "Value") } else { col(it, "Text") });
                    unsafe { SendMessageW(c.hwnd, if combo { CB_ADDSTRING } else { LB_ADDSTRING }, 0, wz(&t).as_ptr() as usize) };
                    c.values.push(col(it, "Value").to_string());
                }
            }
            "SelectionTree" => {
                c.hwnd = child(WS_EX_CLIENTEDGE, "LISTBOX", "", 1 | WS_VSCROLL | WS_TABSTOP | vis | dis, &rect, hwnd, id, cfont);
            }
            "DirectoryCombo" | "VolumeSelectCombo" => {
                c.hwnd = child(0, "COMBOBOX", "", 3 | WS_TABSTOP | vis | dis, &Rect { b: rect.b + 100, ..rect }, hwnd, id, cfont);
            }
            "DirectoryList" | "VolumeCostList" => {
                c.hwnd = child(WS_EX_CLIENTEDGE, "LISTBOX", "", 1 | WS_VSCROLL | WS_TABSTOP | vis | dis, &rect, hwnd, id, cfont);
            }
            "Line" | "ProgressBar" | "Billboard" => {}
            _ => host.log(&format!("dialog {}: control {} of type {} not drawn", name, cname, ty)),
        }
        if cname == cdef {
            d.default = Some(i);
        }
        if cname == ccan {
            d.cancel = Some(i);
        }
        d.ctls.push(c);
    }
    // Subscriptions.
    for r in rows(sid, "EventMapping", |r| r.s("Dialog_") == name) {
        if let Some(i) = d.ctls.iter().position(|c| c.name == col(&r, "Control_")) {
            d.subs.push((col(&r, "Event").to_string(), i, col(&r, "Attribute").to_string()));
        }
    }
    let p = Box::into_raw(d);
    unsafe { SetWindowLongPtrW(hwnd, 0, p as usize) };
    refresh(sid, host, p);
    conditions(sid, host, p);
    unsafe {
        // Windows shows a modal dialog whether or not it says Visible.
        if attr & (D_VISIBLE | D_MODAL) != 0 {
            ShowWindow(hwnd, 5);
            SetForegroundWindow(hwnd);
        }
        // The tab order is the Control_Next chain from Control_First;
        // the focus goes to the first control in it that takes it.
        let mut order = Vec::new();
        let mut cur = cfirst.clone();
        while let Some(i) = dl(p).ctls.iter().position(|c| c.name == cur) {
            if order.contains(&i) {
                break;
            }
            order.push(i);
            cur = col(&crows[i], "Control_Next").to_string();
        }
        let mut prev = 0u32;
        let mut focus = 0u32;
        for &i in &order {
            let c = &dl(p).ctls[i];
            if painted(&c.ty) {
                continue;
            }
            let wins: Vec<u32> = if c.hwnd != 0 { alloc::vec![c.hwnd] } else { c.parts.clone() };
            for w in wins {
                SetWindowPos(w, prev, 0, 0, 0, 0, 0x13); // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE
                prev = w;
                if focus == 0 && c.visible && c.enabled && c.ty != "Line" {
                    focus = w;
                }
            }
        }
        if focus != 0 {
            SetFocus(focus);
        }
    }
    UI.with(|u| u.open.push(p));
    host.log(&format!("dialog {} shown", name));
    Some(p)
}

/// Note where a dialog is, for the one a NewDialog event puts in its place.
fn remember_place(d: *mut Dlg) {
    let mut r = Rect { l: 0, t: 0, r: 0, b: 0 };
    if unsafe { GetWindowRect(dl(d).hwnd, &mut r) } != 0 {
        UI.with(|u| u.replaced = Some(((r.l + r.r) / 2, (r.t + r.b) / 2)));
    }
}

fn destroy(p: *mut Dlg) {
    UI.with(|u| {
        u.open.retain(|&x| x != p);
        if u.modeless == Some(p) {
            u.modeless = None;
        }
        u.pending.retain(|e| e.0 != dl(p).hwnd);
    });
    let d = unsafe { Box::from_raw(p) };
    unsafe {
        SetWindowLongPtrW(d.hwnd, 0, 0);
        DestroyWindow(d.hwnd);
    }
}

/// Put the properties' values in the controls that show them.
fn refresh(sid: u32, host: &mut Win32Host, p: *mut Dlg) {
    let n = dl(p).ctls.len();
    for i in 0..n {
        let (ty, prop, hwnd) = {
            let c = &dl(p).ctls[i];
            (c.ty.clone(), c.prop.clone(), c.hwnd)
        };
        let v = if prop.is_empty() { String::new() } else { get(sid, &prop) };
        match ty.as_str() {
            "Edit" => unsafe {
                if win_text(hwnd) != v {
                    SetWindowTextW(hwnd, wz(&v).as_ptr());
                }
            },
            "PathEdit" => unsafe {
                let v = dir_value(sid, &prop);
                if win_text(hwnd) != v {
                    SetWindowTextW(hwnd, wz(&v).as_ptr());
                }
            },
            "MaskedEdit" => unsafe {
                // Spread the value over the groups.
                let c = &dl(p).ctls[i];
                let chars: Vec<char> = v.chars().collect();
                let mut at = 0;
                for (k, &(kind, len)) in c.mask.iter().enumerate() {
                    let part: String = chars.iter().skip(at).take(len).collect();
                    at += len;
                    if kind != 0 && win_text(c.parts[k]) != part {
                        SetWindowTextW(c.parts[k], wz(&part).as_ptr());
                    }
                }
            },
            "CheckBox" => unsafe {
                SendMessageW(hwnd, BM_SETCHECK, !v.is_empty() as usize, 0);
            },
            "RadioButtonGroup" => unsafe {
                let c = &dl(p).ctls[i];
                for (k, &b) in c.parts.iter().enumerate() {
                    SendMessageW(b, BM_SETCHECK, (c.values[k] == v) as usize, 0);
                }
            },
            "ListBox" | "ComboBox" | "ListView" => unsafe {
                let c = &dl(p).ctls[i];
                let sel = c.values.iter().position(|x| *x == v).unwrap_or(usize::MAX);
                SendMessageW(hwnd, if ty == "ComboBox" { CB_SETCURSEL } else { LB_SETCURSEL }, sel, 0);
            },
            "SelectionTree" => {
                let feats = feature_list(sid);
                let sel = unsafe { SendMessageW(hwnd, LB_GETCURSEL, 0, 0) };
                unsafe { SendMessageW(hwnd, LB_RESETCONTENT, 0, 0) };
                let mut names = Vec::new();
                for (f, depth, title, _) in &feats {
                    let mark = if feature_on(sid, f) { "[x]" } else { "[  ]" };
                    let mut line = String::new();
                    for _ in 0..*depth {
                        line.push_str("    ");
                    }
                    line.push_str(&format!("{} {}", mark, fmt(sid, host, title)));
                    unsafe { SendMessageW(hwnd, LB_ADDSTRING, 0, wz(&line).as_ptr() as usize) };
                    names.push(f.clone());
                }
                // The first feature is selected when the dialog comes up.
                let sel = if sel as i32 == -1 { 0 } else { sel };
                unsafe { SendMessageW(hwnd, LB_SETCURSEL, sel, 0) };
                let f = names.get(sel).cloned();
                dl(p).ctls[i].values = names;
                if let Some(f) = f {
                    selected(sid, host, p, &prop, &f);
                }
            }
            "VolumeSelectCombo" => unsafe {
                let v = dir_value(sid, &prop);
                let vols = volumes(dl(p).ctls[i].attr);
                SendMessageW(hwnd, CB_RESETCONTENT, 0, 0);
                for d in &vols {
                    SendMessageW(hwnd, CB_ADDSTRING, 0, wz(d).as_ptr() as usize);
                }
                let sel = vols.iter().position(|d| v.len() >= 2 && d[..2].eq_ignore_ascii_case(&v[..2]));
                match sel {
                    Some(k) => SendMessageW(hwnd, CB_SETCURSEL, k, 0),
                    // No drive chosen yet: the first, and the property says so.
                    None if !vols.is_empty() && !prop.is_empty() => {
                        SendMessageW(hwnd, CB_SETCURSEL, 0, 0);
                        set_quiet(sid, host, &prop, &vols[0], false);
                        0
                    }
                    None => 0,
                };
                dl(p).ctls[i].values = vols;
            },
            "DirectoryCombo" => unsafe {
                let v = dir_value(sid, &prop);
                SendMessageW(hwnd, CB_RESETCONTENT, 0, 0);
                SendMessageW(hwnd, CB_ADDSTRING, 0, wz(&v).as_ptr() as usize);
                SendMessageW(hwnd, CB_SETCURSEL, 0, 0);
            },
            "DirectoryList" => {
                let v = dir_value(sid, &prop);
                let subs = subdirs(&v);
                unsafe { SendMessageW(hwnd, LB_RESETCONTENT, 0, 0) };
                for s in &subs {
                    unsafe { SendMessageW(hwnd, LB_ADDSTRING, 0, wz(s).as_ptr() as usize) };
                }
                dl(p).ctls[i].values = subs;
            }
            "VolumeCostList" => unsafe {
                let v = dir_value(sid, "TARGETDIR");
                let drive: String = v.chars().take(2).collect();
                SendMessageW(hwnd, LB_RESETCONTENT, 0, 0);
                SendMessageW(hwnd, LB_ADDSTRING, 0, wz(&format!("{}\\", drive)).as_ptr() as usize);
            },
            "Text" | "GroupBox" => {
                // Texts that show properties follow them (unless an event
                // owns them).
                let subscribed = dl(p).subs.iter().any(|s| s.1 == i && s.2 == "Text");
                let t = dl(p).ctls[i].text.clone();
                if !subscribed && t.contains('[') {
                    let s = fmt(sid, host, &t);
                    unsafe {
                        if dl(p).ctls[i].shown != s {
                            dl(p).ctls[i].shown = s;
                            InvalidateRect(dl(p).hwnd, &dl(p).ctls[i].r, 1);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// The ControlCondition table: hide, show, enable, disable, default.
fn conditions(sid: u32, host: &mut Win32Host, p: *mut Dlg) {
    let name = dl(p).name.clone();
    for r in rows(sid, "ControlCondition", |r| r.s("Dialog_") == name) {
        if !holds(sid, host, col(&r, "Condition")) {
            continue;
        }
        let Some(i) = (&dl(p).ctls).iter().position(|c| c.name == col(&r, "Control_")) else { continue };
        let action = col(&r, "Action").to_ascii_lowercase();
        unsafe {
            let d = &mut *p;
            let c = &mut d.ctls[i];
            let wins: Vec<u32> = if c.hwnd != 0 { alloc::vec![c.hwnd] } else if !painted(&c.ty) { c.parts.clone() } else { Vec::new() };
            match action.as_str() {
                "hide" | "show" => {
                    let on = action == "show";
                    if c.visible != on {
                        c.visible = on;
                        for &w in &wins {
                            ShowWindow(w, if on { 5 } else { 0 });
                        }
                        if painted(&c.ty) {
                            InvalidateRect(d.hwnd, &c.r, 1);
                        }
                    }
                }
                "enable" | "disable" => {
                    let on = action == "enable";
                    if c.enabled != on {
                        c.enabled = on;
                        for &w in &wins {
                            EnableWindow(w, on as i32);
                        }
                        if painted(&c.ty) {
                            InvalidateRect(d.hwnd, &c.r, 1);
                        }
                    }
                }
                "default" => {
                    if let Some(old) = d.default {
                        if old != i && d.ctls[old].hwnd != 0 {
                            SendMessageW(d.ctls[old].hwnd, BM_SETSTYLE, 0, 1);
                        }
                    }
                    d.default = Some(i);
                    if d.ctls[i].hwnd != 0 {
                        SendMessageW(d.ctls[i].hwnd, BM_SETSTYLE, 1, 1);
                    }
                }
                _ => {}
            }
        }
    }
}

/// What a control's notification does to its property; true when the
/// control has events to publish (a click).
fn control_changed(sid: u32, host: &mut Win32Host, p: *mut Dlg, i: usize, code: u32, hwnd_from: u32) -> bool {
    let (ty, prop) = (dl(p).ctls[i].ty.clone(), dl(p).ctls[i].prop.clone());
    match ty.as_str() {
        "PushButton" => code == 0,
        "CheckBox" if code == 0 => {
            let (h, v) = (dl(p).ctls[i].hwnd, dl(p).ctls[i].values[0].clone());
            let on = unsafe { SendMessageW(h, BM_GETCHECK, 0, 0) } != 0;
            if !prop.is_empty() {
                set(sid, host, &prop, if on { &v } else { "" });
            }
            true
        }
        "RadioButtonGroup" if code == 0 => {
            let v = {
                let c = &dl(p).ctls[i];
                c.parts.iter().position(|&b| b == hwnd_from).map(|k| c.values[k].clone())
            };
            if let Some(v) = v {
                if !prop.is_empty() {
                    set(sid, host, &prop, &v);
                }
            }
            true
        }
        "Edit" | "PathEdit" if code == 0x300 => {
            let t = win_text(dl(p).ctls[i].hwnd);
            if !prop.is_empty() && get(sid, &prop) != t {
                let password = dl(p).ctls[i].attr & A_PASSWORD != 0;
                set_quiet(sid, host, &prop, &t, password);
            }
            false
        }
        "MaskedEdit" if code == 0x300 => {
            let (val, full, next) = {
                let c = &dl(p).ctls[i];
                let mut val = String::new();
                let mut full = true;
                let mut lit = 0;
                let mut next = 0u32;
                for (k, &(kind, len)) in c.mask.iter().enumerate() {
                    if kind == 0 {
                        val.push_str(&c.values[lit]);
                        lit += 1;
                        continue;
                    }
                    let t = win_text(c.parts[k]);
                    if t.chars().count() < len {
                        full = false;
                    } else if c.parts[k] == hwnd_from {
                        // Full: on to the next group.
                        next = c.mask[k + 1..].iter().zip(&c.parts[k + 1..]).find(|((kd, _), _)| *kd != 0).map(|(_, &h)| h).unwrap_or(0);
                    }
                    val.push_str(&t);
                }
                (val, full, next)
            };
            if !prop.is_empty() {
                let v = if full { val } else { String::new() };
                if get(sid, &prop) != v {
                    set_quiet(sid, host, &prop, &v, true);
                }
            }
            if next != 0 {
                unsafe { SetFocus(next) };
            }
            false
        }
        "ListBox" | "ComboBox" | "ListView" | "VolumeSelectCombo" if code == 1 => {
            let (h, combo) = (dl(p).ctls[i].hwnd, ty == "ComboBox" || ty == "VolumeSelectCombo");
            let sel = unsafe { SendMessageW(h, if combo { CB_GETCURSEL } else { LB_GETCURSEL }, 0, 0) };
            let v = dl(p).ctls[i].values.get(sel).cloned();
            if let (Some(v), false) = (v, prop.is_empty()) {
                set(sid, host, &prop, &v);
            }
            false
        }
        "SelectionTree" if code == 1 || code == 2 => {
            let h = dl(p).ctls[i].hwnd;
            let sel = unsafe { SendMessageW(h, LB_GETCURSEL, 0, 0) };
            let Some(f) = dl(p).ctls[i].values.get(sel).cloned() else { return false };
            if code == 2 {
                let on = feature_on(sid, &f);
                set_feature(sid, &f, !on);
                host.log(&format!("feature {} set {}", f, if on { "absent" } else { "local" }));
            }
            if code == 2 {
                refresh(sid, host, p);
            } else {
                selected(sid, host, p, &prop, &f);
            }
            false
        }
        "DirectoryList" if code == 2 => {
            let h = dl(p).ctls[i].hwnd;
            let sel = unsafe { SendMessageW(h, LB_GETCURSEL, 0, 0) };
            if let Some(n) = dl(p).ctls[i].values.get(sel).cloned() {
                let cur = dir_value(sid, &prop);
                let new = format!("{}\\{}\\", cur.trim_end_matches('\\'), n);
                set(sid, host, &prop, &new);
                refresh(sid, host, p);
            }
            false
        }
        _ => false,
    }
}

/// The feature `f` is the one selected in a SelectionTree with property
/// `prop`: what the dialog shows of it, and its directory's property in
/// `prop`, for SelectionBrowse.
fn selected(sid: u32, host: &mut Win32Host, p: *mut Dlg, prop: &str, f: &str) {
    if let Some((_, _, _, desc)) = feature_list(sid).iter().find(|x| x.0 == f) {
        let d = fmt(sid, host, desc);
        publish(p, "SelectionDescription", &d);
        publish(p, "SelectionSize", if feature_on(sid, f) { "This feature will be installed on the local hard drive." } else { "This feature will not be available." });
    }
    let dir = rows(sid, "Feature", |r| r.s("Feature") == f).first().map(|r| col(r, "Directory_").to_string()).unwrap_or_default();
    // Nothing for a feature that is not installed or has no directory.
    let path = if dir.is_empty() || !feature_on(sid, f) { String::new() } else { dir_value(sid, &dir) };
    publish(p, "SelectionPath", &path);
    if !prop.is_empty() && !dir.is_empty() {
        with_se(sid, |se| se.set(prop, &dir));
    }
}

/// Send an event's value to the controls subscribed to it.
fn publish(p: *mut Dlg, event: &str, text: &str) {
    unsafe {
        let d = &mut *p;
        for k in 0..d.subs.len() {
            let (ev, i, attr) = (&d.subs[k].0, d.subs[k].1, &d.subs[k].2);
            if !ev.eq_ignore_ascii_case(event) {
                continue;
            }
            let c = &mut d.ctls[i];
            match attr.as_str() {
                "Text" => {
                    if c.hwnd != 0 {
                        SetWindowTextW(c.hwnd, wz(text).as_ptr());
                    } else if c.shown != text {
                        c.shown = text.to_string();
                        InvalidateRect(d.hwnd, &c.r, 1);
                    }
                }
                "Visible" => {
                    c.visible = text != "0";
                    InvalidateRect(d.hwnd, &c.r, 1);
                }
                _ => {}
            }
        }
    }
}

/// Progress for the subscribed bars.
fn progress(p: *mut Dlg, f: impl Fn(&mut (u64, u64))) {
    unsafe {
        let d = &mut *p;
        for k in 0..d.subs.len() {
            let i = d.subs[k].1;
            if d.subs[k].2 != "Progress" {
                continue;
            }
            let c = &mut d.ctls[i];
            let old = c.progress;
            f(&mut c.progress);
            if c.progress != old {
                InvalidateRect(d.hwnd, &c.r, 0);
            }
        }
    }
}

/// Run a control's events (ControlEvent). Some(end) when one ends the
/// dialog.
fn events(sid: u32, host: &mut Win32Host, p: *mut Dlg, i: usize) -> Option<End> {
    let (dname, cname) = (dl(p).name.clone(), dl(p).ctls[i].name.clone());
    let mut evs = rows(sid, "ControlEvent", |r| r.s("Dialog_") == dname && r.s("Control_") == cname);
    evs.sort_by_key(|r| int(r, "Ordering"));
    let mut end = None;
    for r in &evs {
        let (ev, arg, cond) = (col(r, "Event").to_string(), col(r, "Argument").to_string(), col(r, "Condition").to_string());
        if !holds(sid, host, &cond) {
            continue;
        }
        let a = fmt(sid, host, &arg);
        host.log(&format!("dialog {}: control {}: event {} {}", dname, cname, ev, a));
        if ev.starts_with('[') && ev.ends_with(']') {
            let prop = &ev[1..ev.len() - 1];
            let v = if arg == "{}" { String::new() } else { a.clone() };
            set(sid, host, prop, &v);
            continue;
        }
        match ev.as_str() {
            "EndDialog" => {
                end = Some(match a.as_str() {
                    "Exit" => End::Exit,
                    "Retry" => End::Retry,
                    "Ignore" => End::Ignore,
                    _ => End::Return,
                })
            }
            "NewDialog" => end = Some(End::New(a.clone())),
            "SpawnDialog" | "SelectionBrowse" => {
                if spawn(sid, host, p, &a) == End::Exit {
                    return Some(End::Exit);
                }
            }
            "SpawnWaitDialog" => {}
            "DoAction" => {
                let r = crate::install::run_action(sid, &a, host);
                host.log(&format!("dialog action {} returned {}", a, r));
            }
            "SetTargetPath" => {
                let path = get(sid, &a);
                with_se(sid, |se| {
                    if se.dirs.is_empty() {
                        se.resolve_dirs();
                    }
                    se.set(&a, &msi::session::dir_path(&path));
                    se.resolve_dirs();
                });
            }
            "SetInstallLevel" => {
                set(sid, host, "INSTALLLEVEL", &a);
                crate::install::run_action(sid, "CostFinalize", host);
            }
            "AddLocal" | "AddSource" | "Remove" | "Reinstall" => {
                let on = ev != "Remove";
                if a == "ALL" {
                    let names: Vec<String> = with_se(sid, |se| se.features.keys().cloned().collect()).unwrap_or_default();
                    for f in names {
                        set_feature(sid, &f, on);
                    }
                } else {
                    set_feature(sid, &a, on);
                }
            }
            "ReinstallMode" => set(sid, host, "REINSTALLMODE", &a),
            "ValidateProductID" => {
                crate::install::run_action(sid, "ValidateProductID", host);
            }
            "DirectoryListUp" => {
                if let Some(c) = dl(p).ctls.iter().find(|c| c.ty == "DirectoryList") {
                    let prop = c.prop.clone();
                    let cur = dir_value(sid, &prop);
                    let t = cur.trim_end_matches('\\');
                    if let Some(k) = t.rfind('\\') {
                        set(sid, host, &prop, &format!("{}\\", &t[..k]));
                    }
                }
            }
            "DirectoryListNew" => {
                if let Some(c) = dl(p).ctls.iter().find(|c| c.ty == "DirectoryList") {
                    let cur = dir_value(sid, &c.prop.clone());
                    let mut n = 1;
                    let mut path = format!("{}\\New Folder", cur.trim_end_matches('\\'));
                    while unsafe { GetFileAttributesW(wz(&path).as_ptr()) } != 0xffff_ffff {
                        n += 1;
                        path = format!("{}\\New Folder {}", cur.trim_end_matches('\\'), n);
                    }
                    unsafe { CreateDirectoryW(wz(&path).as_ptr(), 0) };
                }
            }
            "Reset" | "CheckTargetPath" | "CheckExistingTargetPath" | "EnableRollback" | "Help" | "DirectoryListOpen" => {}
            _ => host.log(&format!("dialog {}: event {} not handled", dname, ev)),
        }
    }
    refresh(sid, host, p);
    conditions(sid, host, p);
    end
}

/// Run a dialog over its parent until it ends.
fn spawn(sid: u32, host: &mut Win32Host, parent: *mut Dlg, name: &str) -> End {
    let ph = dl(parent).hwnd;
    let Some(d) = build(sid, name, host, ph) else { return End::Return };
    unsafe { EnableWindow(ph, 0) };
    let e = run_loop(sid, host, d);
    unsafe { EnableWindow(ph, 1) };
    if matches!(e, End::New(_)) {
        remember_place(d);
    }
    destroy(d);
    unsafe { SetForegroundWindow(ph) };
    refresh(sid, host, parent);
    conditions(sid, host, parent);
    match e {
        End::New(n) => spawn(sid, host, parent, &n),
        e => e,
    }
}

/// Wait for a process (a custom action's program) while the wizard's
/// windows go on answering messages, as Windows Installer's UI thread
/// does. InstallShield 5's 16-bit SETUP (the JRE that Delphi 7 installs)
/// broadcasts with SendMessage and would wait for a window that does not
/// answer.
pub fn wait_pumping(h: u32) {
    loop {
        // 1: messages came in (QS_ALLINPUT | QS_SENDMESSAGE).
        if unsafe { MsgWaitForMultipleObjects(1, &handle(h), 0, 0xFFFF_FFFF, 0x04FF) } != 1 {
            return;
        }
        let mut m = MSG0;
        while unsafe { PeekMessageW(&mut m, 0, 0, 0, 1) } != 0 {
            unsafe {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

/// The modal loop of one dialog.
fn run_loop(sid: u32, host: &mut Win32Host, p: *mut Dlg) -> End {
    loop {
        let mut m = MSG0;
        if unsafe { GetMessageW(&mut m, 0, 0, 0) } <= 0 {
            return End::Exit;
        }
        let h = dl(p).hwnd;
        if unsafe { IsDialogMessageW(h, &m) } == 0 {
            unsafe {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        loop {
            let ev = UI.with(|u| if u.pending.is_empty() { None } else { Some(u.pending.remove(0)) });
            let Some((wh, id, code, from)) = ev else { break };
            if wh != h {
                continue;
            }
            let i = match id {
                1 => dl(p).default,
                2 => dl(p).cancel,
                _ if id >= 1000 => Some((id - 1000) as usize),
                _ => None,
            };
            let Some(i) = i.filter(|&i| i < dl(p).ctls.len()) else { continue };
            let clicked = if id < 1000 { true } else { control_changed(sid, host, p, i, code, from) };
            let clicked = if id >= 1000 && !clicked && code == 0 && dl(p).ctls[i].ty == "RadioButtonGroup" { true } else { clicked };
            if clicked {
                if let Some(e) = events(sid, host, p, i) {
                    return e;
                }
            } else if id >= 1000 {
                conditions(sid, host, p);
            }
        }
    }
}

/// Close the modeless dialog (a new one is coming, or the install ended).
fn close_modeless() {
    if let Some(m) = UI.with(|u| u.modeless.take()) {
        destroy(m);
    }
}

/// Show a dialog from a sequence and run it to its end: the action's
/// result.
pub fn run(sid: u32, name: &str, host: &mut Win32Host) -> u32 {
    let attr = rows(sid, "Dialog", |r| r.s("Dialog") == name).first().map(|r| int(r, "Attributes") as u32).unwrap_or(0);
    if attr & D_KEEPMODELESS == 0 {
        close_modeless();
    }
    let mut name = name.to_string();
    loop {
        let Some(d) = build(sid, &name, host, 0) else { return ERROR_SUCCESS };
        if dl(d).attr & D_MODAL == 0 {
            // Modeless: it stays up while the sequence goes on.
            UI.with(|u| u.modeless = Some(d));
            pump();
            return ERROR_SUCCESS;
        }
        let e = run_loop(sid, host, d);
        if matches!(e, End::New(_)) {
            remember_place(d);
        }
        destroy(d);
        host.log(&format!("dialog {} ended: {:?}", name, e));
        match e {
            End::New(n) => name = n,
            End::Return | End::Ignore => return ERROR_SUCCESS,
            End::Exit => return ERROR_INSTALL_USEREXIT,
            End::Retry => return 1604, // ERROR_INSTALL_SUSPEND
        }
    }
}

/// Handle what is waiting for the dialogs while the engine works (the
/// session is busy: only painting, and Cancel).
pub fn pump() -> bool {
    let mut cancel = false;
    let mut m = MSG0;
    while unsafe { PeekMessageW(&mut m, 0, 0, 0, 1) } != 0 {
        let top = UI.with(|u| u.open.last().copied());
        let used = top.is_some_and(|d| unsafe { IsDialogMessageW(dl(d).hwnd, &m) } != 0);
        if !used {
            unsafe {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
    let evs = UI.with(|u| core::mem::take(&mut u.pending));
    for (wh, id, code, _) in evs {
        let Some(d) = UI.with(|u| u.open.iter().copied().find(|&d| dl(d).hwnd == wh)) else { continue };
        let cancel_id = dl(d).cancel.map(|i| 1000 + i as u32);
        if (id == 2 || Some(id) == cancel_id) && code == 0 {
            let yes = unsafe { MessageBoxW(wh, wz("Are you sure you want to cancel the installation?").as_ptr(), wz("Windows Installer").as_ptr(), 4 | 0x20) } == 6;
            cancel |= yes;
        }
    }
    cancel
}

/// A message from the engine for the dialogs (ActionText, ActionData,
/// progress). Some(answer) when a dialog took it.
pub fn message(kind: u32, rec: &Record) -> Option<i32> {
    let open: Vec<*mut Dlg> = UI.with(|u| u.open.clone());
    if open.is_empty() {
        return None;
    }
    match kind & 0xff00_0000 {
        MSG_ACTIONSTART => {
            let text = rec.get(2).to_text();
            let text = if text.is_empty() { rec.get(1).to_text() } else { text };
            for &d in &open {
                publish(d, "ActionText", &text);
                progress(d, |_| {});
                dl(d).per_data = 0;
            }
        }
        MSG_ACTIONDATA => {
            let text = msi::format::format_record(&msi::format::NoLookup, rec);
            for &d in &open {
                publish(d, "ActionData", &text);
                let per = dl(d).per_data;
                if per > 0 {
                    progress(d, |p| p.0 += per);
                }
            }
        }
        MSG_PROGRESS => {
            let f = |i: usize| rec.get(i).as_int().unwrap_or(0) as i64;
            for &d in &open {
                match f(1) {
                    0 => progress(d, |p| *p = (0, f(2).max(0) as u64)),
                    1 => dl(d).per_data = if f(3) != 0 { f(2).max(0) as u64 } else { 0 },
                    2 => progress(d, |p| p.0 += f(2).max(0) as u64),
                    3 => progress(d, |p| p.1 += f(2).max(0) as u64),
                    _ => {}
                }
            }
        }
        _ => return None,
    }
    if pump() {
        return Some(2); // IDCANCEL
    }
    Some(1)
}

/// The install is over: close what is still up.
pub fn close_all() {
    close_modeless();
    while let Some(d) = UI.with(|u| u.open.last().copied()) {
        destroy(d);
    }
}
