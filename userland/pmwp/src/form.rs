//! Small helpers for rs2's own dialogs: a modal dialog whose behaviour
//! is one closure (`run`), and a list of text columns in a container
//! (`Table`), as the sharing notebook's pages and dialogs use them.

#![allow(static_mut_refs)]

use alloc::string::String;
use alloc::vec::Vec;

use crate::pm::*;
use crate::util::z;

pub fn bytes(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u32 as u8).collect()
}

pub fn text(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

// ---- Items ----

pub const ES_UNREADABLE: u32 = 0x0080;
pub const ES_READONLY: u32 = 0x0020;
const WC_COMBOBOX: u16 = 2;

pub fn label(t: &str, at: (i16, i16, i16)) -> Item {
    crate::book::label(&bytes(t), at)
}

/// An entry field (ES_AUTOSCROLL | ES_MARGIN and `style`).
pub fn entry(id: u16, (x, y, cx): (i16, i16, i16), style: u32) -> Item {
    item(WC_ENTRYFIELD, b"", WS_VISIBLE | WS_TABSTOP | WS_GROUP | 0x0004 | 0x0008 | style, (x, y, cx, 8), id)
}

pub fn button(t: &str, id: u16, (x, y, cx): (i16, i16, i16)) -> Item {
    item(WC_BUTTON, &bytes(t), WS_VISIBLE | WS_TABSTOP, (x, y, cx, 13), id)
}

/// OK (the default button) and Cancel, at the bottom left.
pub fn ok_cancel(ok: &str) -> [Item; 2] {
    [
        item(WC_BUTTON, &bytes(ok), WS_VISIBLE | WS_TABSTOP | WS_GROUP | 0x0400, (8, 4, 50, 14), DID_OK as u16),
        item(WC_BUTTON, b"Cancel", WS_VISIBLE | WS_TABSTOP, (64, 4, 50, 14), DID_CANCEL as u16),
    ]
}

pub fn checkbox(t: &str, id: u16, (x, y, cx): (i16, i16, i16)) -> Item {
    item(WC_BUTTON, &bytes(t), WS_VISIBLE | WS_TABSTOP | WS_GROUP | BS_AUTOCHECKBOX, (x, y, cx, 10), id)
}

/// A field with a list to drop down (CBS_DROPDOWN), or (`only`) only to
/// choose from (CBS_DROPDOWNLIST); `rows` are the list's.
pub fn combo(id: u16, (x, y, cx): (i16, i16, i16), rows: i16, only: bool) -> Item {
    let drop = rows * 8 + 4;
    item(WC_COMBOBOX, b"", WS_VISIBLE | WS_TABSTOP | WS_GROUP | if only { 4 } else { 2 }, (x, y - drop, cx, drop + 12), id)
}

pub fn combo_fill(h: u32, id: u16, items: &[String], sel: &str) {
    unsafe { WinSendDlgItemMsg(h, id as u32, LM_DELETEALL, 0, 0) };
    for (i, s) in items.iter().enumerate() {
        let t = z(&bytes(s));
        unsafe { WinSendDlgItemMsg(h, id as u32, LM_INSERTITEM, 0xffff, t.as_ptr() as u32) };
        if s.eq_ignore_ascii_case(sel) {
            unsafe { WinSendDlgItemMsg(h, id as u32, LM_SELECTITEM, i as u32, 1) };
        }
    }
    if !sel.is_empty() {
        set(h, id, sel);
    }
}

pub fn set(h: u32, id: u16, t: &str) {
    set_item_text(h, id as u32, &bytes(t));
}

/// A field's text, without the spaces around it.
pub fn get(h: u32, id: u16) -> String {
    String::from(text(&item_text(h, id as u32)).trim())
}

pub fn limit(h: u32, id: u16, n: u32) {
    unsafe { WinSendDlgItemMsg(h, id as u32, EM_SETTEXTLIMIT, n, 0) };
}

pub fn enable(h: u32, id: u16, on: bool) {
    unsafe { WinEnableWindow(WinWindowFromID(h, id as u32), on as u32) };
}

/// Give a control the focus as the dialog opens.
pub fn focus(h: u32, id: u16) -> bool {
    unsafe { WinSetFocus(HWND_DESKTOP, WinWindowFromID(h, id as u32)) };
    true
}

// ---- Modal dialogs ----

pub enum Ev {
    /// The controls are there (answer true after `focus`).
    Init,
    /// A button (DID_OK among them).
    Command(u16),
    /// A control's notification.
    Control(u16, u32),
}

struct Form<'a> {
    on: &'a mut dyn FnMut(u32, Ev) -> bool,
    /// `on` is at work: what its own changes to the controls tell is not
    /// passed on.
    busy: bool,
}

extern "C" fn form_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    if msg == WM_INITDLG {
        unsafe { WinSetWindowULong(h, QWL_USER, b) };
    }
    let f = unsafe { WinQueryWindowULong(h, QWL_USER) } as *mut Form;
    if f.is_null() {
        return unsafe { WinDefDlgProc(h, msg, a, b) };
    }
    let id = (a & 0xffff) as u16;
    let ev = match msg {
        WM_INITDLG => Ev::Init,
        WM_COMMAND if id != DID_CANCEL as u16 => Ev::Command(id),
        WM_CONTROL => Ev::Control(id, a >> 16),
        _ => return unsafe { WinDefDlgProc(h, msg, a, b) },
    };
    // Only touched through the pointer: `on` sends messages that come
    // back here.
    unsafe {
        if (*f).busy {
            return 0;
        }
        (*f).busy = true;
        let init = matches!(ev, Ev::Init);
        let on: *mut dyn FnMut(u32, Ev) -> bool = &mut *(*f).on;
        let done = (*on)(h, ev);
        (*f).busy = false;
        if init {
            return done as u32;
        }
        if done {
            WinDismissDlg(h, DID_OK);
        }
    }
    0
}

/// The frame window `h` is in (the owner of dialogs opened from it).
pub fn frame_of(mut h: u32) -> u32 {
    // QW_PARENT
    const QW_PARENT: i32 = 5;
    if h == 0 || h == HWND_DESKTOP {
        return HWND_DESKTOP;
    }
    for _ in 0..12 {
        let p = unsafe { WinQueryWindow(h, QW_PARENT) };
        // The desktop's own parent is none.
        if p == 0 || unsafe { WinQueryWindow(p, QW_PARENT) } == 0 {
            return h;
        }
        h = p;
    }
    h
}

/// A modal dialog in the middle of the screen. `on` answers its events;
/// true closes it, and `run` is then true (Cancel: false).
pub fn run(owner: u32, title: &str, (cx, cy): (i16, i16), items: Vec<Item>, on: &mut dyn FnMut(u32, Ev) -> bool) -> bool {
    let tpl = template(dialog_frame(&bytes(title), cx, cy), items);
    let mut f = Form { on, busy: false };
    let dlg = unsafe { WinCreateDlg(HWND_DESKTOP, frame_of(owner), form_proc as *const () as u32, tpl.as_ptr(), &mut f as *mut Form as u32) };
    if dlg == 0 {
        return false;
    }
    center(dlg);
    let r = unsafe { WinProcessDlg(dlg) };
    unsafe {
        WinSetWindowULong(dlg, QWL_USER, 0);
        WinDestroyWindow(dlg);
    }
    r == DID_OK
}

pub fn say(owner: u32, title: &str, t: &str) {
    message(frame_of(owner), &bytes(t), &bytes(title), MB_OK | MB_INFORMATION | MB_MOVEABLE);
}

pub fn ask(owner: u32, title: &str, t: &str) -> bool {
    message(frame_of(owner), &bytes(t), &bytes(title), MB_YESNO | MB_ICONQUESTION | MB_MOVEABLE) == MBID_YES
}

// ---- Lists of columns ----

struct Table {
    cnr: u32,
    /// Each row's record, key and strings (the container points to them).
    rows: Vec<(u32, String, Vec<Vec<u8>>)>,
}

static mut TABLES: Vec<Table> = Vec::new();

/// A list's place in a template (CCS_READONLY | CCS_SINGLESEL).
pub fn table(id: u16, (x, y, cx, cy): (i16, i16, i16, i16)) -> Item {
    item((WC_CONTAINER & 0xffff) as u16, b"", WS_VISIBLE | WS_TABSTOP | WS_GROUP | CCS_SINGLESEL | 0x0020, (x, y, cx, cy), id)
}

/// Make the columns (once, as the dialog or page opens).
pub fn table_init(h: u32, id: u16, columns: &[&'static [u8]]) {
    let c = unsafe { WinWindowFromID(h, id as u32) };
    unsafe {
        TABLES.retain(|t| t.cnr != c && WinIsWindow(0, t.cnr) != 0);
        TABLES.push(Table { cnr: c, rows: Vec::new() });
    }
    let mut ci = [0u32; 23];
    ci[0] = 92;
    ci[5] = CV_DETAIL | CA_DETAILSVIEWTITLES;
    send(c, CM_SETCNRINFO, ci.as_ptr() as u32, CMA_FLWINDOWATTR);
    let first = send(c, CM_ALLOCDETAILFIELDINFO, columns.len() as u32, 0);
    let mut f = first;
    for (i, t) in columns.iter().enumerate() {
        if f == 0 {
            return;
        }
        wr(f, 4, CFA_STRING | CFA_LEFT | CFA_VCENTER | CFA_FIREADONLY | if i + 1 < columns.len() { CFA_SEPARATOR } else { 0 });
        wr(f, 8, CFA_LEFT | CFA_VCENTER);
        wr(f, 12, t.as_ptr() as u32);
        wr(f, 16, (R_KEY + 4 * i) as u32);
        f = rd(f, 24);
    }
    let fi: [u32; 4] = [16, CMA_END, 1, columns.len() as u32];
    send(c, CM_INSERTDETAILFIELDINFO, first, fi.as_ptr() as u32);
}

/// Show these rows (a key and the columns' texts); the row selected
/// before stays so.
pub fn table_fill(h: u32, id: u16, rows: Vec<(String, Vec<String>)>) {
    let c = unsafe { WinWindowFromID(h, id as u32) };
    let keep = table_key(h, id);
    let Some(t) = (unsafe { TABLES.iter_mut().find(|t| t.cnr == c) }) else { return };
    send(c, CM_REMOVERECORD, 0, mp(0, CMA_FREE | CMA_INVALIDATE));
    t.rows.clear();
    for (key, cols) in rows {
        let r = send(c, CM_ALLOCRECORD, 4 * cols.len() as u32, 1);
        if r == 0 {
            break;
        }
        let strs: Vec<Vec<u8>> = cols.iter().map(|s| z(&bytes(s))).collect();
        for off in [R_PSZICON, R_PSZTEXT, R_PSZNAME, R_PSZTREE] {
            wr(r, off, strs[0].as_ptr() as u32);
        }
        for (i, s) in strs.iter().enumerate() {
            wr(r, R_KEY + 4 * i, s.as_ptr() as u32);
        }
        t.rows.push((r, key, strs));
        let ri: [u32; 6] = [24, CMA_END, 0, 0, 1, 1];
        send(c, CM_INSERTRECORD, r, ri.as_ptr() as u32);
    }
    let sel = keep.and_then(|k| t.rows.iter().find(|r| r.1 == k)).or(t.rows.first()).map(|r| r.0);
    if let Some(r) = sel {
        send(c, CM_SETRECORDEMPHASIS, r, mp(1, CRA_SELECTED | CRA_CURSORED));
    }
    unsafe { WinInvalidateRect(c, core::ptr::null(), 1) };
}

/// The selected row's key.
pub fn table_key(h: u32, id: u16) -> Option<String> {
    let c = unsafe { WinWindowFromID(h, id as u32) };
    let t = unsafe { TABLES.iter().find(|t| t.cnr == c) }?;
    if t.rows.is_empty() {
        return None;
    }
    let r = send(c, CM_QUERYRECORDEMPHASIS, CMA_FIRST, CRA_SELECTED);
    t.rows.iter().find(|x| x.0 == r).map(|x| x.1.clone())
}
