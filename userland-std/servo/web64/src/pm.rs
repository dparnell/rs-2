//! Small helpers over the PM calls: text, menus, dialogs, the clipboard.
//!
//! PM is 32-bit code: what it is given pointers to must be below 4 GB,
//! where this program's heap often is not. [`Low`] is such memory.
//! PM's text is in the process's code page; what that lacks is shown as a
//! look-alike or a question mark.

use std::cell::Cell;
use std::ptr::null_mut;

use os2::*;

#[path = "../../../webcore/src/codepage.rs"]
#[allow(dead_code)]
mod codepage;

/// A NUL-terminated string, or other bytes, below 4 GB.
pub struct Low(*mut u8);

impl Low {
    pub fn new(b: &[u8]) -> Low {
        let p = rs2libc::malloc::low_memalign(16, b.len() + 2);
        assert!(!p.is_null(), "no memory below 4 GB");
        unsafe {
            std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
            p.add(b.len()).write_bytes(0, 2);
        }
        Low(p)
    }
    pub fn ptr<T>(&self) -> *mut T {
        self.0.cast()
    }
}

impl Drop for Low {
    fn drop(&mut self) {
        unsafe { rs2libc::malloc::low_free(self.0) }
    }
}

pub fn encode(s: &str) -> Vec<u8> {
    codepage::encode(s, codepage::current())
}

pub fn z(s: &str) -> Low {
    Low::new(&encode(&s.replace('\0', "")))
}

pub fn decode(b: &[u8]) -> String {
    // The high half of the code page, read back from the encoder's table.
    thread_local!(static HIGH: Vec<char> = {
        let cp = codepage::current();
        let mut t = vec!['?'; 128];
        for c in ('\u{80}'..='\u{25ff}').rev() {
            let mut v = Vec::new();
            codepage::encode_char(c, cp, &mut v);
            // (Several characters may look alike; the first is the one.)
            if let [b] = v[..]
                && b >= 0x80
            {
                t[b as usize - 0x80] = c;
            }
        }
        t
    });
    HIGH.with(|h| b.iter().map(|&c| if c < 0x80 { c as char } else { h[c as usize - 0x80] }).collect())
}

pub fn send(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    unsafe { WinSendMsg(h, m, a, b) }
}

pub fn set_text(h: HWND, t: &str) {
    unsafe { WinSetWindowText(h, z(t).ptr()) };
}

pub fn text(h: HWND) -> String {
    let buf = Low::new(&[0; 4096]);
    let n = unsafe { WinQueryWindowText(h, 4096, buf.ptr()) } as usize;
    decode(unsafe { std::slice::from_raw_parts(buf.ptr::<u8>(), n.min(4095)) })
}

/// Width and height.
pub fn size(h: HWND) -> (i32, i32) {
    let mut r = RECTL::default();
    unsafe { WinQueryWindowRect(h, &mut r) };
    (r.xRight, r.yTop)
}

pub fn place(h: HWND, x: i32, y: i32, cx: i32, cy: i32) {
    unsafe { WinSetWindowPos(h, 0, x, y, cx.max(0), cy.max(0), SWP_MOVE | SWP_SIZE) };
}

pub fn show(h: HWND, on: bool) {
    unsafe { WinShowWindow(h, on as BOOL) };
}

/// Whether the window itself is shown (whatever its parent is).
pub fn visible(h: HWND) -> bool {
    unsafe { WinQueryWindowULong(h, QWL_STYLE) & WS_VISIBLE != 0 }
}

pub fn invalidate(h: HWND) {
    unsafe { WinInvalidateRect(h, null_mut(), 0) };
}

pub fn enable(h: HWND, on: bool) {
    unsafe {
        if (WinIsWindowEnabled(h) != 0) != on {
            WinEnableWindow(h, on as BOOL);
        }
    }
}

pub fn child(parent: HWND, class: PCSZ, label: &str, style: ULONG, id: ULONG) -> HWND {
    unsafe { WinCreateWindow(parent, class, z(label).ptr(), style, 0, 0, 10, 10, parent, HWND_TOP, id, null_mut(), null_mut()) }
}

pub fn low16(p: MPARAM) -> u32 {
    p as usize as u32 & 0xffff
}

pub fn high16(p: MPARAM) -> u32 {
    (p as usize as u32) >> 16
}

/// A mouse message's position: x, and y from the window's top.
pub fn position(h: HWND, mp1: MPARAM) -> (i32, i32) {
    (low16(mp1) as i16 as i32, size(h).1 - 1 - high16(mp1) as i16 as i32)
}

pub fn pointer_in(h: HWND) -> POINTL {
    let mut p = POINTL { x: 0, y: 0 };
    unsafe {
        WinQueryPointerPos(HWND_DESKTOP, &mut p);
        WinMapWindowPoints(HWND_DESKTOP, h, &mut p, 1);
    }
    p
}

/// The editing keys that PM's entry field does not know: Ctrl+A, C, X and V
/// (it has Ctrl+Insert and the like). True: it was one.
pub fn edit_key(h: HWND, mp1: MPARAM, mp2: MPARAM) -> bool {
    let fl = low16(mp1);
    if fl & KC_CTRL == 0 || fl & (KC_ALT | KC_VIRTUALKEY) != 0 {
        return false;
    }
    let (m, a) = match (low16(mp2) as u8).to_ascii_lowercase() {
        b'a' => (EM_SETSEL, mpfrom2short(0, 4000)),
        b'c' => (EM_COPY, MPVOID),
        b'x' => (EM_CUT, MPVOID),
        b'v' => (EM_PASTE, MPVOID),
        _ => return false,
    };
    if fl & KC_KEYUP == 0 {
        send(h, m, a, MPVOID);
    }
    true
}

// ---- Dialogs ----

/// A message box; true for OK or Yes.
pub fn message(owner: HWND, title: &str, text: &str, style: ULONG) -> bool {
    const MBID_OK: ULONG = 1;
    const MBID_YES: ULONG = 6;
    // A page can ask for any amount of text.
    let text: String = text.chars().take(1500).collect();
    let r = unsafe { WinMessageBox(HWND_DESKTOP, owner, z(&text).ptr(), z(title).ptr(), 0, style | MB_MOVEABLE) };
    r == MBID_OK || r == MBID_YES
}

/// PM's file dialog: the name chosen.
pub fn file_dialog(owner: HWND, title: &str, name: &str, save: bool) -> Option<String> {
    let (title, ok) = (z(title), z(if save { "~Save" } else { "~Open" }));
    let mut f: FILEDLG = unsafe { std::mem::zeroed() };
    f.cbSize = size_of::<FILEDLG>() as ULONG;
    f.fl = FDS_CENTER | if save { FDS_SAVEAS_DIALOG | FDS_ENABLEFILELB } else { FDS_OPEN_DIALOG };
    f.pszTitle = title.ptr();
    f.pszOKButton = ok.ptr();
    let name = encode(&name.replace('/', "\\"));
    let n = name.len().min(259);
    f.szFullFile[..n].copy_from_slice(&name[..n]);
    f.sEAType = -1;
    let low = Low::new(unsafe { std::slice::from_raw_parts((&raw const f).cast::<u8>(), size_of::<FILEDLG>()) });
    let r = unsafe { WinFileDlg(HWND_DESKTOP, owner, low.ptr()) };
    let f = unsafe { &*low.ptr::<FILEDLG>() };
    const DID_OK: LONG = 1;
    if r == 0 || f.lReturn != DID_OK {
        return None;
    }
    let end = f.szFullFile.iter().position(|&c| c == 0).unwrap_or(260);
    Some(decode(&f.szFullFile[..end]))
}

thread_local!(static ANSWER: Cell<Option<bool>> = const { Cell::new(None) });

const ID_OK: u16 = 1;
const ID_CANCEL: u16 = 2;

unsafe extern "C" fn ask_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    match m {
        WM_COMMAND => ANSWER.set(Some(low16(a) as u16 == ID_OK)),
        WM_CLOSE => ANSWER.set(Some(false)),
        WM_ERASEBACKGROUND => return 1 as MRESULT,
        WM_PAINT => unsafe {
            let mut r = RECTL::default();
            let hps = WinBeginPaint(h, 0, null_mut());
            WinQueryWindowRect(h, &mut r);
            WinFillRect(hps, &mut r, CLR_PALEGRAY);
            WinEndPaint(hps);
        },
        _ => return unsafe { WinDefWindowProc(h, m, a, b) },
    }
    MPVOID
}

/// Ask for lines of text: (label, value, hidden). None: cancelled.
pub fn ask(hab: HAB, owner: HWND, title: &str, text: &str, fields: &[(&str, &str, bool)]) -> Option<Vec<String>> {
    const W: i32 = 460;
    let class = c"Web64.Ask";
    unsafe { WinRegisterClass(hab, Low::new(class.to_bytes()).ptr(), Some(ask_proc), CS_SIZEREDRAW | CS_CLIPCHILDREN, 0) };
    let mut fl = FCF_TITLEBAR | FCF_SYSMENU | FCF_DLGBORDER | FCF_NOBYTEALIGN;
    let mut client = 0;
    let frame = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0, &mut fl, Low::new(class.to_bytes()).ptr(), z(title).ptr(), 0, 0, 0, &mut client) };
    if frame == 0 {
        return None;
    }
    let lines = (text.chars().count() as i32 / 60 + 1 + text.matches('\n').count() as i32).min(8);
    let h = 12 + lines * 18 + 10 + fields.len() as i32 * 48 + 48;
    let mut y = h - 12 - lines * 18;
    let label = SS_TEXT | (DT_LEFT | DT_TOP | DT_WORDBREAK) as ULONG | WS_VISIBLE;
    place(child(client, WC_STATIC, text, label, 0xffff), 14, y, W - 28, lines * 18);
    y -= 10;
    let entries: Vec<HWND> = fields
        .iter()
        .enumerate()
        .map(|(i, (name, value, hidden))| {
            place(child(client, WC_STATIC, name, label, 0xffff), 14, y - 18, W - 28, 18);
            let e = child(client, WC_ENTRYFIELD, "", ES_MARGIN | ES_AUTOSCROLL | if *hidden { ES_UNREADABLE } else { 0 } | WS_VISIBLE, 10 + i as ULONG);
            send(e, EM_SETTEXTLIMIT, mpfromlong(1000), MPVOID);
            set_text(e, value);
            send(e, EM_SETSEL, mpfrom2short(0, 1000), MPVOID);
            place(e, 16, y - 40, W - 32, 20);
            y -= 48;
            e
        })
        .collect();
    let ok = child(client, WC_BUTTON, "OK", BS_PUSHBUTTON | BS_DEFAULT | WS_VISIBLE, ID_OK as ULONG);
    let cancel = child(client, WC_BUTTON, "Cancel", BS_PUSHBUTTON | WS_VISIBLE, ID_CANCEL as ULONG);
    place(ok, 14, 10, 80, 28);
    place(cancel, 102, 10, 80, 28);
    unsafe {
        let (sw, sh) = size(HWND_DESKTOP);
        let mut r = RECTL { xLeft: 0, yBottom: 0, xRight: W, yTop: h };
        WinCalcFrameRect(frame, &mut r, 0);
        let (w, h) = (r.xRight - r.xLeft, r.yTop - r.yBottom);
        WinSetOwner(frame, owner);
        WinEnableWindow(owner, 0);
        WinSetWindowPos(frame, HWND_TOP, (sw - w) / 2, (sh - h) / 2, w, h, SWP_MOVE | SWP_SIZE | SWP_SHOW | SWP_ACTIVATE | SWP_ZORDER);
        let stops: Vec<HWND> = entries.iter().copied().chain([ok, cancel]).collect();
        WinSetFocus(HWND_DESKTOP, stops[0]);
        ANSWER.set(None);
        let mut q = QMSG::default();
        while ANSWER.get().is_none() && WinGetMsg(hab, &mut q, 0, 0, 0) != 0 {
            if q.msg == WM_CHAR && WinIsChild(q.hwnd, frame) != 0 {
                if entries.contains(&q.hwnd) && edit_key(q.hwnd, q.mp1, q.mp2) {
                    continue;
                }
                let (fl, vk) = (low16(q.mp1), high16(q.mp2) as ULONG);
                if fl & (KC_VIRTUALKEY | KC_KEYUP) == KC_VIRTUALKEY {
                    let at = stops.iter().position(|&s| s == q.hwnd).unwrap_or(0);
                    match vk {
                        VK_ENTER | VK_NEWLINE => ANSWER.set(Some(q.hwnd != cancel)),
                        VK_ESC => ANSWER.set(Some(false)),
                        VK_TAB => drop(WinSetFocus(HWND_DESKTOP, stops[(at + 1) % stops.len()])),
                        VK_BACKTAB => drop(WinSetFocus(HWND_DESKTOP, stops[(at + stops.len() - 1) % stops.len()])),
                        _ => drop(WinDispatchMsg(hab, &mut q)),
                    }
                    continue;
                }
            }
            WinDispatchMsg(hab, &mut q);
        }
        let values = (ANSWER.take() == Some(true)).then(|| entries.iter().map(|&e| self::text(e)).collect());
        WinEnableWindow(owner, 1);
        WinDestroyWindow(frame);
        WinSetActiveWindow(HWND_DESKTOP, owner);
        values
    }
}

// ---- Menus ----

pub enum Item<'a> {
    Text(u16, &'a str, bool),
    Separator,
    /// A menu of its own.
    Sub(&'a str, Vec<Item<'a>>),
}

/// A menu window, not shown.
fn menu(owner: HWND, items: &[Item]) -> HWND {
    unsafe {
        let menu = WinCreateWindow(HWND_DESKTOP, WC_MENU, z("").ptr(), 0, 0, 0, 0, 0, owner, HWND_TOP, 0, null_mut(), null_mut());
        for i in items {
            let (style, id, label, on, sub) = match i {
                Item::Text(id, label, on) => (MIS_TEXT, *id, *label, *on, 0),
                Item::Separator => (MIS_SEPARATOR, 0, "", true, 0),
                Item::Sub(label, items) => (MIS_TEXT, 0, *label, true, self::menu(owner, items)),
            };
            let m = MENUITEM { iPosition: MIT_END, afStyle: style as USHORT, afAttribute: if on { 0 } else { MIA_DISABLED as USHORT }, id, hwndSubMenu: sub, hItem: 0 };
            // (A tilde would mark a key.)
            let (m, label) = (Low::new(std::slice::from_raw_parts((&raw const m).cast(), size_of::<MENUITEM>())), z(&label.replace('~', "~~")));
            send(menu, MM_INSERTITEM, m.ptr(), label.ptr());
        }
        menu
    }
}

/// A pop-up menu at the pointer; what is chosen comes to `owner` as
/// WM_COMMAND.
pub fn popup(owner: HWND, at: POINTL, items: &[Item]) -> HWND {
    unsafe {
        let menu = menu(owner, items);
        WinPopupMenu(owner, owner, menu, at.x, at.y, 0, PU_HCONSTRAIN | PU_VCONSTRAIN | PU_KEYBOARD | PU_MOUSEBUTTON1 | PU_MOUSEBUTTON2);
        menu
    }
}

// ---- The clipboard ----

/// The format Mozilla's programs for OS/2 use: UTF-16, ended by a 0.
fn unicode_format() -> ULONG {
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), Low::new(b"text/unicode").ptr()) as ULONG }
}

pub fn clipboard_text(hab: HAB) -> Option<String> {
    unsafe {
        if WinOpenClipbrd(hab) == 0 {
            return None;
        }
        let wide = WinQueryClipbrdData(hab, unicode_format()) as usize as *const u16;
        let bytes = WinQueryClipbrdData(hab, CF_TEXT) as usize as *const u8;
        let t = if !wide.is_null() {
            let n = (0..).take_while(|&i| wide.add(i).read_unaligned() != 0).count();
            let v: Vec<u16> = (0..n).map(|i| wide.add(i).read_unaligned()).collect();
            Some(String::from_utf16_lossy(&v))
        } else if !bytes.is_null() {
            Some(decode(std::ffi::CStr::from_ptr(bytes.cast()).to_bytes()))
        } else {
            None
        };
        WinCloseClipbrd(hab);
        t.map(|t| t.replace("\r\n", "\n"))
    }
}

pub fn set_clipboard(hab: HAB, t: Option<&str>) {
    // Memory for the clipboard's owner, PM.
    let give = |b: &[u8]| unsafe {
        let mut p: PVOID = null_mut();
        match DosAllocSharedMem(&mut p, null_mut(), b.len() as ULONG, OBJ_GIVEABLE | PAG_READ | PAG_WRITE | PAG_COMMIT) {
            0 => {
                std::ptr::copy_nonoverlapping(b.as_ptr(), p.cast(), b.len());
                p as usize as ULONG
            }
            _ => 0,
        }
    };
    unsafe {
        if WinOpenClipbrd(hab) == 0 {
            return;
        }
        WinEmptyClipbrd(hab);
        if let Some(t) = t {
            let t = t.replace('\0', "").replace("\r\n", "\n").replace('\n', "\r\n");
            let mut b = encode(&t);
            b.push(0);
            let wide: Vec<u8> = t.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            for (b, format) in [(b, CF_TEXT), (wide, unicode_format())] {
                let p = give(&b);
                if p != 0 {
                    WinSetClipbrdData(hab, p, format, CFI_POINTER);
                }
            }
        }
        WinCloseClipbrd(hab);
    }
}
