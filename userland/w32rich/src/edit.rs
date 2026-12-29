//! The rich edit window: its state, messages, keys, mouse, clipboard,
//! undo, streaming and printing.
//!
//! Positions inside are the document's (a paragraph mark one character);
//! RichEdit 1.0 (class RICHEDIT) counts a mark as CR LF, two positions,
//! in every message, so positions in and out are converted (`ext`,
//! `int`).

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::doc::*;
use crate::layout::{self, Fonts, Frame, Line, Look, twips};
use crate::rtf;
use crate::win::*;
use crate::at;

// Window messages.
const WM_CREATE: u32 = 0x01;
const WM_SIZE: u32 = 0x05;
const WM_SETFOCUS: u32 = 0x07;
const WM_KILLFOCUS: u32 = 0x08;
const WM_ENABLE: u32 = 0x0a;
const WM_SETREDRAW: u32 = 0x0b;
const WM_SETTEXT: u32 = 0x0c;
const WM_GETTEXT: u32 = 0x0d;
const WM_GETTEXTLENGTH: u32 = 0x0e;
const WM_PAINT: u32 = 0x0f;
const WM_ERASEBKGND: u32 = 0x14;
const WM_SETCURSOR: u32 = 0x20;
const WM_SETFONT: u32 = 0x30;
const WM_GETFONT: u32 = 0x31;
const WM_NOTIFY: u32 = 0x4e;
const WM_STYLECHANGED: u32 = 0x7d;
const WM_NCCREATE: u32 = 0x81;
const WM_NCDESTROY: u32 = 0x82;
const WM_GETDLGCODE: u32 = 0x87;
const WM_KEYDOWN: u32 = 0x100;
const WM_CHAR: u32 = 0x102;
const WM_COMMAND: u32 = 0x111;
const WM_TIMER: u32 = 0x113;
const WM_HSCROLL: u32 = 0x114;
const WM_VSCROLL: u32 = 0x115;
const WM_MOUSEMOVE: u32 = 0x200;
const WM_LBUTTONDOWN: u32 = 0x201;
const WM_LBUTTONUP: u32 = 0x202;
const WM_LBUTTONDBLCLK: u32 = 0x203;
const WM_MOUSEWHEEL: u32 = 0x20a;
const WM_CAPTURECHANGED: u32 = 0x215;
const WM_CUT: u32 = 0x300;
const WM_COPY: u32 = 0x301;
const WM_PASTE: u32 = 0x302;
const WM_CLEAR: u32 = 0x303;
const WM_UNDO: u32 = 0x304;
const WM_PRINTCLIENT: u32 = 0x318;

// Edit messages.
const EM_GETSEL: u32 = 0xb0;
const EM_SETSEL: u32 = 0xb1;
const EM_GETRECT: u32 = 0xb2;
const EM_SETRECT: u32 = 0xb3;
const EM_SETRECTNP: u32 = 0xb4;
const EM_SCROLL: u32 = 0xb5;
const EM_LINESCROLL: u32 = 0xb6;
const EM_SCROLLCARET: u32 = 0xb7;
const EM_GETMODIFY: u32 = 0xb8;
const EM_SETMODIFY: u32 = 0xb9;
const EM_GETLINECOUNT: u32 = 0xba;
const EM_LINEINDEX: u32 = 0xbb;
const EM_GETHANDLE: u32 = 0xbd;
const EM_GETTHUMB: u32 = 0xbe;
const EM_LINELENGTH: u32 = 0xc1;
const EM_REPLACESEL: u32 = 0xc2;
const EM_GETLINE: u32 = 0xc4;
const EM_LIMITTEXT: u32 = 0xc5;
const EM_CANUNDO: u32 = 0xc6;
const EM_UNDO: u32 = 0xc7;
const EM_LINEFROMCHAR: u32 = 0xc9;
const EM_EMPTYUNDOBUFFER: u32 = 0xcd;
const EM_GETFIRSTVISIBLELINE: u32 = 0xce;
const EM_SETREADONLY: u32 = 0xcf;
const EM_SETMARGINS: u32 = 0xd3;
const EM_GETMARGINS: u32 = 0xd4;
const EM_GETLIMITTEXT: u32 = 0xd5;
const EM_POSFROMCHAR: u32 = 0xd6;
const EM_CHARFROMPOS: u32 = 0xd7;

// Rich edit messages (WM_USER + n).
const EM_CANPASTE: u32 = 0x432;
const EM_DISPLAYBAND: u32 = 0x433;
const EM_EXGETSEL: u32 = 0x434;
const EM_EXLIMITTEXT: u32 = 0x435;
const EM_EXLINEFROMCHAR: u32 = 0x436;
const EM_EXSETSEL: u32 = 0x437;
const EM_FINDTEXT: u32 = 0x438;
const EM_FORMATRANGE: u32 = 0x439;
const EM_GETCHARFORMAT: u32 = 0x43a;
const EM_GETEVENTMASK: u32 = 0x43b;
const EM_GETOLEINTERFACE: u32 = 0x43c;
const EM_GETPARAFORMAT: u32 = 0x43d;
const EM_GETSELTEXT: u32 = 0x43e;
const EM_HIDESELECTION: u32 = 0x43f;
const EM_PASTESPECIAL: u32 = 0x440;
const EM_REQUESTRESIZE: u32 = 0x441;
const EM_SELECTIONTYPE: u32 = 0x442;
const EM_SETBKGNDCOLOR: u32 = 0x443;
const EM_SETCHARFORMAT: u32 = 0x444;
const EM_SETEVENTMASK: u32 = 0x445;
const EM_SETOLECALLBACK: u32 = 0x446;
const EM_SETPARAFORMAT: u32 = 0x447;
const EM_SETTARGETDEVICE: u32 = 0x448;
const EM_STREAMIN: u32 = 0x449;
const EM_STREAMOUT: u32 = 0x44a;
const EM_GETTEXTRANGE: u32 = 0x44b;
const EM_FINDWORDBREAK: u32 = 0x44c;
const EM_SETOPTIONS: u32 = 0x44d;
const EM_GETOPTIONS: u32 = 0x44e;
const EM_FINDTEXTEX: u32 = 0x44f;
const EM_SETUNDOLIMIT: u32 = 0x452;
const EM_REDO: u32 = 0x454;
const EM_CANREDO: u32 = 0x455;
const EM_GETUNDONAME: u32 = 0x456;
const EM_GETREDONAME: u32 = 0x457;
const EM_STOPGROUPTYPING: u32 = 0x458;
const EM_SETTEXTMODE: u32 = 0x459;
const EM_GETTEXTMODE: u32 = 0x45a;
const EM_AUTOURLDETECT: u32 = 0x45b;
const EM_GETTEXTEX: u32 = 0x45e;
const EM_GETTEXTLENGTHEX: u32 = 0x45f;
const EM_SHOWSCROLLBAR: u32 = 0x460;
const EM_SETTEXTEX: u32 = 0x461;
const EM_FINDTEXTW: u32 = 0x47b;
const EM_FINDTEXTEXW: u32 = 0x47c;
const EM_GETSCROLLPOS: u32 = 0x4dd;
const EM_SETSCROLLPOS: u32 = 0x4de;
const EM_GETZOOM: u32 = 0x4e0;

// Notifications.
const EN_SETFOCUS: u32 = 0x100;
const EN_KILLFOCUS: u32 = 0x200;
const EN_CHANGE: u32 = 0x300;
const EN_UPDATE: u32 = 0x400;
const EN_MAXTEXT: u32 = 0x501;
const EN_HSCROLL: u32 = 0x601;
const EN_VSCROLL: u32 = 0x602;
const EN_MSGFILTER: u32 = 0x700;
const EN_REQUESTRESIZE: u32 = 0x701;
const EN_SELCHANGE: u32 = 0x702;
const EN_PROTECTED: u32 = 0x704;

const ENM_CHANGE: u32 = 1;
const ENM_UPDATE: u32 = 2;
const ENM_SCROLL: u32 = 4;
const ENM_KEYEVENTS: u32 = 0x10000;
const ENM_MOUSEEVENTS: u32 = 0x20000;
const ENM_SELCHANGE: u32 = 0x80000;
const ENM_PROTECTED: u32 = 0x200000;

// Styles.
const ES_CENTER: u32 = 1;
const ES_RIGHT: u32 = 2;
const ES_MULTILINE: u32 = 4;
const ES_AUTOHSCROLL: u32 = 0x80;
const ES_NOHIDESEL: u32 = 0x100;
const ES_READONLY: u32 = 0x800;
const ES_DISABLENOSCROLL: u32 = 0x2000;
const WS_HSCROLL: u32 = 0x10_0000;
const WS_VSCROLL: u32 = 0x20_0000;
const GWL_STYLE: i32 = -16;
const GWL_ID: i32 = -12;

const ECO_READONLY: u32 = 0x800;

const SF_TEXT: u32 = 1;
const SF_UNICODE: u32 = 0x10;
const SFF_SELECTION: u32 = 0x8000;

const FR_DOWN: u32 = 1;
const FR_WHOLEWORD: u32 = 2;
const FR_MATCHCASE: u32 = 4;

const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_PRIOR: u32 = 0x21;
const VK_NEXT: u32 = 0x22;
const VK_END: u32 = 0x23;
const VK_HOME: u32 = 0x24;
const VK_LEFT: u32 = 0x25;
const VK_UP: u32 = 0x26;
const VK_RIGHT: u32 = 0x27;
const VK_DOWN: u32 = 0x28;
const VK_INSERT: u32 = 0x2d;
const VK_DELETE: u32 = 0x2e;

const COLOR_WINDOW: i32 = 5;
const COLOR_WINDOWTEXT: i32 = 8;
const COLOR_HIGHLIGHT: i32 = 13;
const COLOR_HIGHLIGHTTEXT: i32 = 14;
const COLOR_BTNFACE: i32 = 15;
const COLOR_GRAYTEXT: i32 = 17;

const DEFAULT_LIMIT: usize = 32767;

#[derive(Clone)]
struct Snap {
    text: Vec<u16>,
    cf: Vec<u16>,
    pf: Vec<u16>,
    end_pf: u16,
    end_cf: u16,
    sel: (usize, usize),
}

pub struct Rich {
    /// RichEdit 1.0 (paragraph marks are CR LF outside).
    v1: bool,
    doc: Doc,
    default_cf: u16,
    anchor: usize,
    active: usize,
    /// The format typing uses, set at an empty selection.
    ins_cf: Option<u16>,
    lines: Vec<Line>,
    /// The paragraph marks' positions (for `ext`/`int`).
    marks: Vec<usize>,
    fonts: Fonts,
    yscroll: i32,
    xscroll: i32,
    margins: (i32, i32),
    rect: Option<Rect>,
    event_mask: u32,
    limit: usize,
    bk: Option<u32>,
    modified: bool,
    hide_sel: bool,
    focused: bool,
    redraw: bool,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    typing: bool,
    undo_limit: usize,
    /// EM_SETTARGETDEVICE's line width: None wraps at the window.
    target: Option<i32>,
    font: u32,
    dragging: bool,
    word_drag: Option<(usize, usize)>,
    up_x: Option<i32>,
    options: u32,
    plain_mode: bool,
    // What has changed, for the notifications sent once a message is done.
    sel_was: (usize, usize),
    changed: bool,
    /// EM_REPLACESEL with wParam FALSE: no undo step.
    no_undo: bool,
    /// The Text Object Model (tom.rs): its objects, where its ranges are,
    /// Freeze's count, edits undone in one go and undo turned off.
    tom: *mut tom::Shared,
    ranges: Vec<Option<(usize, usize)>>,
    /// How many objects have each place.
    range_uses: Vec<u32>,
    freeze: i32,
    undo_group: u32,
    undo_off: bool,
}

#[path = "tom.rs"]
mod tom;

/// The process's last copy: the plain text put on the clipboard and the
/// RTF it came from (rs2's clipboard holds text only), for a paste.
static mut CLIP: Option<(Vec<u16>, Vec<u8>)> = None;

fn st(h: u32) -> Option<&'static mut Rich> {
    let p = unsafe { GetWindowLongPtrW(h, 0) } as *mut Rich;
    (!p.is_null()).then(|| unsafe { &mut *p })
}

fn style(h: u32) -> u32 {
    unsafe { GetWindowLongW(h, GWL_STYLE) }
}

fn sys(i: i32) -> u32 {
    unsafe { GetSysColor(i) }
}

fn lo(l: usize) -> i32 {
    l as u16 as i16 as i32
}

fn hi(l: usize) -> i32 {
    (l >> 16) as u16 as i16 as i32
}

fn screen_dpi() -> (i32, i32) {
    let dc = unsafe { GetDC(0) };
    let r = unsafe { (GetDeviceCaps(dc, 88), GetDeviceCaps(dc, 90)) };
    unsafe { ReleaseDC(0, dc) };
    (if r.0 > 0 { r.0 } else { 96 }, if r.1 > 0 { r.1 } else { 96 })
}

/// A character format from a font (LOGFONT, W form).
fn cf_of_font(hfont: u32, dpi: i32) -> CharFmt {
    let mut lf = [0u8; 92];
    let mut f = CharFmt::default();
    if unsafe { GetObjectW(hfont, 92, lf.as_mut_ptr()) } == 0 {
        return f;
    }
    let h = i32::from_le_bytes(lf[0..4].try_into().unwrap()).abs();
    if h > 0 {
        f.height = h * 1440 / dpi.max(1);
    }
    let w = i32::from_le_bytes(lf[16..20].try_into().unwrap());
    f.weight = if w > 0 { w as u16 } else { 400 };
    if f.weight >= 600 {
        f.effects |= CFE_BOLD;
    }
    if lf[20] != 0 {
        f.effects |= CFE_ITALIC;
    }
    if lf[21] != 0 {
        f.effects |= CFE_UNDERLINE;
    }
    if lf[22] != 0 {
        f.effects |= CFE_STRIKEOUT;
    }
    f.charset = lf[23];
    f.pitch = lf[27];
    let face: Vec<u16> = lf[28..92].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    if !face.is_empty() {
        f.face = face;
    }
    f
}

impl Rich {
    fn sel(&self) -> (usize, usize) {
        (self.anchor.min(self.active), self.anchor.max(self.active))
    }

    fn len(&self) -> usize {
        self.doc.len()
    }

    /// The outside position of an inside one.
    fn ext(&self, i: usize) -> i32 {
        let i = i.min(self.len());
        if !self.v1 {
            return i as i32;
        }
        (i + self.marks.partition_point(|&m| m < i)) as i32
    }

    /// The inside position of an outside one (-1: the end).
    fn int(&self, e: i32) -> usize {
        if e < 0 {
            return self.len();
        }
        let e = e as usize;
        if !self.v1 {
            return e.min(self.len());
        }
        // A position after mark j outside is its inside one + j + 1.
        let mut lo = 0;
        let mut hi = self.marks.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.marks[mid] + mid + 2 <= e {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        e.saturating_sub(lo).min(self.len())
    }

    fn ext_len(&self) -> usize {
        self.ext(self.len()) as usize
    }

    /// Text of [a, b), paragraph marks as CR LF if `crlf`.
    fn text(&self, a: usize, b: usize, crlf: bool) -> Vec<u16> {
        let mut v = Vec::with_capacity(b.saturating_sub(a) + 16);
        for &c in &self.doc.text[a.min(self.len())..b.min(self.len())] {
            v.push(c);
            if c == CR && crlf {
                v.push(10);
            }
        }
        v
    }

    fn line_of(&self, i: usize) -> usize {
        let k = self.lines.partition_point(|l| l.start <= i);
        k.saturating_sub(1)
    }

    fn snap(&self) -> Snap {
        Snap { text: self.doc.text.clone(), cf: self.doc.cf.clone(), pf: self.doc.pf.clone(), end_pf: self.doc.end_pf, end_cf: self.doc.end_cf, sel: (self.anchor, self.active) }
    }

    fn restore(&mut self, s: Snap) {
        self.edited_to(&s.text);
        self.doc.text = s.text;
        self.doc.cf = s.cf;
        self.doc.pf = s.pf;
        self.doc.end_pf = s.end_pf;
        self.doc.end_cf = s.end_cf;
        self.anchor = s.sel.0.min(self.doc.len());
        self.active = s.sel.1.min(self.doc.len());
    }

    /// Note an undo step (typing continues the last one).
    fn checkpoint(&mut self, typing: bool) {
        if self.no_undo || self.undo_off || self.undo_group > 0 {
            return;
        }
        if typing && self.typing && !self.undo.is_empty() {
            return;
        }
        self.typing = typing;
        let s = self.snap();
        self.undo.push(s);
        // Each step is a copy of the text and its formats: a long text
        // keeps fewer (about 8 MB of them at most).
        let per = 6 * self.len() + 64;
        let most = (8 << 20) / per;
        while self.undo.len() > self.undo_limit.min(most).max(1) {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn insert_cf(&self, a: usize, b: usize) -> u16 {
        if a < b {
            return self.doc.cf[a];
        }
        self.ins_cf.unwrap_or_else(|| self.doc.cf_for_insert(a))
    }
}

/// Plain text coming in: CR LF, LF and CR are paragraph marks; a single
/// line control keeps the first line only.
fn plain_in(s: &[u16], multiline: bool) -> Vec<u16> {
    let mut v = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == CR {
            if s.get(i + 1) == Some(&10) {
                i += 1;
            }
            v.push(CR);
        } else if c == 10 {
            v.push(CR);
        } else if c != 0 {
            v.push(c);
        }
        i += 1;
    }
    if !multiline && let Some(p) = v.iter().position(|&c| c == CR) {
        v.truncate(p);
    }
    v
}

// ---- Layout, scrolling, caret ----

fn client(h: u32) -> Rect {
    let mut r = Rect::default();
    unsafe { GetClientRect(h, &mut r) };
    r
}

fn format_rect(h: u32, t: &Rich) -> Rect {
    if let Some(r) = t.rect {
        return r;
    }
    let c = client(h);
    Rect::new(c.l + 1 + t.margins.0, c.t + 1, (c.r - 1 - t.margins.1).max(c.l + 2 + t.margins.0), c.b)
}

fn wraps(h: u32, t: &Rich) -> Option<i32> {
    let s = style(h);
    if s & ES_MULTILINE == 0 || t.target == Some(-1) || (t.target.is_none() && s & ES_AUTOHSCROLL != 0) {
        return None;
    }
    if let Some(w) = t.target {
        return Some(twips(w, t.fonts.dpix).max(8));
    }
    let r = format_rect(h, t);
    Some((r.r - r.l).max(8))
}

/// Lay the text out again (after any change of text, formats or size).
fn relayout(h: u32) {
    let Some(t) = st(h) else { return };
    let wrap = wraps(h, t);
    let dc = unsafe { GetDC(h) };
    t.lines = layout::layout(&t.doc, &mut t.fonts, dc, 0, &Frame { wrap }, None);
    unsafe { ReleaseDC(h, dc) };
    t.marks.clear();
    for (i, &c) in t.doc.text.iter().enumerate() {
        if c == CR {
            t.marks.push(i);
        }
    }
    clamp_scroll(h);
}

fn content_height(t: &Rich) -> i32 {
    t.lines.last().map_or(0, |l| l.y + l.h)
}

fn content_width(t: &Rich) -> i32 {
    t.lines.iter().map(|l| l.x + l.w).max().unwrap_or(0)
}

fn clamp_scroll(h: u32) {
    let Some(t) = st(h) else { return };
    let r = format_rect(h, t);
    let maxy = (content_height(t) - (r.b - r.t)).max(0);
    t.yscroll = t.yscroll.clamp(0, maxy);
    let maxx = (content_width(t) + 4 - (r.r - r.l)).max(0);
    t.xscroll = if wraps(h, t).is_some() { 0 } else { t.xscroll.clamp(0, maxx) };
    scroll_bars(h);
}

fn scroll_bars(h: u32) {
    let Some(t) = st(h) else { return };
    let s = style(h);
    let r = format_rect(h, t);
    let dis = if s & ES_DISABLENOSCROLL != 0 { 8 } else { 0 };
    if s & WS_VSCROLL != 0 {
        let si = [28u32, 7 | dis, 0, (content_height(t) - 1).max(0) as u32, (r.b - r.t).max(0) as u32, t.yscroll as u32, 0];
        unsafe { SetScrollInfo(h, 1, &si, 1) };
    }
    if s & WS_HSCROLL != 0 {
        let si = [28u32, 7 | dis, 0, (content_width(t) + 4).max(0) as u32, (r.r - r.l).max(0) as u32, t.xscroll as u32, 0];
        unsafe { SetScrollInfo(h, 0, &si, 1) };
    }
}

fn invalidate(h: u32) {
    if st(h).is_some_and(|t| t.redraw) {
        unsafe { InvalidateRect(h, core::ptr::null(), 0) };
    }
}

/// Where a position is: (x, y, height) in client coordinates.
fn pos_xy(h: u32, i: usize) -> (i32, i32, i32) {
    let Some(t) = st(h) else { return (0, 0, 16) };
    let r = format_rect(h, t);
    let k = t.line_of(i);
    let Some(l) = t.lines.get(k).copied() else { return (r.l, r.t, 16) };
    let dc = unsafe { GetDC(h) };
    let xs = layout::line_xs(&t.doc, &mut t.fonts, dc, &l);
    unsafe { ReleaseDC(h, dc) };
    let x = xs[(i.max(l.start) - l.start).min(xs.len() - 1)];
    (r.l + x - t.xscroll, r.t + l.y - t.yscroll, l.h)
}

/// The position nearest a point (client coordinates).
fn hit(h: u32, x: i32, y: i32) -> usize {
    let Some(t) = st(h) else { return 0 };
    let r = format_rect(h, t);
    let dy = y - r.t + t.yscroll;
    let k = t.lines.partition_point(|l| l.y + l.h <= dy).min(t.lines.len().saturating_sub(1));
    let Some(l) = t.lines.get(k).copied() else { return 0 };
    let dc = unsafe { GetDC(h) };
    let xs = layout::line_xs(&t.doc, &mut t.fonts, dc, &l);
    unsafe { ReleaseDC(h, dc) };
    let dx = x - r.l + t.xscroll;
    let mut best = 0;
    for j in 0..xs.len() {
        if j + 1 < xs.len() && dx >= (xs[j] + xs[j + 1]) / 2 {
            best = j + 1;
        }
    }
    let mut p = l.start + best;
    // A wrapped line's last position is the next line's first.
    if !l.hard_end() && l.end < t.len() && p >= l.end && l.end > l.start {
        p = l.end - 1;
    }
    p.min(l.text_end)
}

fn place_caret(h: u32) {
    let Some(t) = st(h) else { return };
    if !t.focused {
        return;
    }
    let (x, y, lh) = pos_xy(h, t.active);
    unsafe {
        CreateCaret(h, 0, 1, lh);
        SetCaretPos(x, y);
        ShowCaret(h);
    }
}

/// Scroll so the caret shows.
fn scroll_caret(h: u32) {
    if let Some(t) = st(h) {
        scroll_to(h, t.active);
    }
}

/// Scroll so a position shows.
fn scroll_to(h: u32, i: usize) {
    let Some(t) = st(h) else { return };
    let r = format_rect(h, t);
    let k = t.line_of(i);
    let Some(l) = t.lines.get(k).copied() else { return };
    let (oy, ox) = (t.yscroll, t.xscroll);
    let ht = r.b - r.t;
    if l.y < t.yscroll {
        t.yscroll = l.y;
    } else if l.y + l.h > t.yscroll + ht {
        t.yscroll = (l.y + l.h - ht).max(0);
    }
    if wraps(h, t).is_none() {
        let (x, _, _) = pos_xy(h, i);
        let Some(t) = st(h) else { return };
        let cx = x - r.l + t.xscroll;
        let w = r.r - r.l;
        if cx < t.xscroll {
            t.xscroll = (cx - w / 4).max(0);
        } else if cx >= t.xscroll + w {
            t.xscroll = cx - w * 3 / 4;
        }
    }
    let Some(t) = st(h) else { return };
    if t.yscroll != oy || t.xscroll != ox {
        clamp_scroll(h);
        invalidate(h);
        if t.event_mask & ENM_SCROLL != 0 {
            command(h, if t.yscroll != oy { EN_VSCROLL } else { EN_HSCROLL });
        }
    }
}

fn set_scroll(h: u32, y: i32, x: i32) {
    let Some(t) = st(h) else { return };
    let (oy, ox) = (t.yscroll, t.xscroll);
    t.yscroll = y;
    t.xscroll = x;
    clamp_scroll(h);
    let Some(t) = st(h) else { return };
    if t.yscroll != oy || t.xscroll != ox {
        invalidate(h);
        place_caret(h);
        if t.event_mask & ENM_SCROLL != 0 {
            command(h, if t.yscroll != oy { EN_VSCROLL } else { EN_HSCROLL });
        }
    }
}

/// After the document changed: lay out, show, notify.
fn doc_changed(h: u32) {
    relayout(h);
    let Some(t) = st(h) else { return };
    t.changed = true;
    t.modified = true;
    scroll_caret(h);
    invalidate(h);
    place_caret(h);
}

fn set_sel(h: u32, anchor: usize, active: usize) {
    let Some(t) = st(h) else { return };
    let n = t.len();
    let (a, b) = (anchor.min(n), active.min(n));
    if (t.anchor, t.active) != (a, b) {
        t.ins_cf = None;
        let was = t.sel();
        t.anchor = a;
        t.active = b;
        if was.0 != was.1 || a != b {
            invalidate(h);
        }
    }
    place_caret(h);
}

// ---- Notifications ----

fn command(h: u32, code: u32) {
    let parent = unsafe { GetParent(h) };
    if parent == 0 {
        return;
    }
    let id = unsafe { GetWindowLongW(h, GWL_ID) } & 0xffff;
    unsafe { SendMessageW(parent, WM_COMMAND, (code << 16 | id) as usize, crate::handle(h)) };
}

/// WM_NOTIFY: an NMHDR and what follows it (packed to 4 bytes).
fn notify(h: u32, code: u32, extra: &[u8]) -> usize {
    let parent = unsafe { GetParent(h) };
    if parent == 0 {
        return 0;
    }
    let id = unsafe { GetWindowLongPtrW(h, GWL_ID) };
    const HDR: usize = at(12, 24);
    let mut b = alloc::vec![0u8; HDR + extra.len()];
    let p = b.as_mut_ptr() as usize;
    wrp(p, 0, crate::handle(h));
    wrp(p, crate::PTR, id);
    wr32(p, 2 * crate::PTR, code);
    b[HDR..].copy_from_slice(extra);
    unsafe { SendMessageW(parent, WM_NOTIFY, id, p) }
}

/// The notifications a message's changes call for, once it is done.
fn flush(h: u32) {
    let Some(t) = st(h) else { return };
    let changed = core::mem::replace(&mut t.changed, false);
    let sel = t.sel();
    let sel_moved = sel != t.sel_was;
    t.sel_was = sel;
    let mask = t.event_mask;
    if changed && mask & ENM_UPDATE != 0 {
        command(h, EN_UPDATE);
    }
    if changed && mask & ENM_CHANGE != 0 {
        command(h, EN_CHANGE);
    }
    if (sel_moved || changed) && mask & ENM_SELCHANGE != 0 {
        let Some(t) = st(h) else { return };
        let (a, b) = (t.ext(sel.0), t.ext(sel.1));
        let mut e = [0u8; 10];
        e[0..4].copy_from_slice(&a.to_le_bytes());
        e[4..8].copy_from_slice(&b.to_le_bytes());
        let ty: u16 = if a == b { 0 } else if b - a > 1 { 1 | 4 } else { 1 };
        e[8..10].copy_from_slice(&ty.to_le_bytes());
        notify(h, EN_SELCHANGE, &e);
    }
}

/// A message in an MSGFILTER or ENPROTECTED.
fn message(m: u32, w: usize, l: usize) -> Vec<u8> {
    let mut e = m.to_le_bytes().to_vec();
    e.extend_from_slice(&w.to_le_bytes());
    e.extend_from_slice(&l.to_le_bytes());
    e
}

/// Whether [a, b) may change: protected text asks the parent
/// (EN_PROTECTED; nonzero refuses).
fn may_change(h: u32, a: usize, b: usize, m: u32, w: usize, l: usize) -> bool {
    let Some(t) = st(h) else { return false };
    if t.event_mask & ENM_PROTECTED == 0 {
        return true;
    }
    let prot = |i: usize| i < t.len() && t.doc.cfs[t.doc.cf[i] as usize].effects & CFE_PROTECTED != 0;
    let hit = if a < b { (a..b).any(prot) } else { a > 0 && prot(a - 1) && prot(a) };
    if !hit {
        return true;
    }
    let mut e = message(m, w, l);
    e.extend_from_slice(&t.ext(a).to_le_bytes());
    e.extend_from_slice(&t.ext(b).to_le_bytes());
    notify(h, EN_PROTECTED, &e) == 0
}

// ---- Changing the text ----

/// Replace the selection with text in one format (typing, EM_REPLACESEL,
/// paste). `limit`: stop at the text limit (EN_MAXTEXT).
fn replace_sel_text(h: u32, s: &[u16], typing: bool, limit: bool) -> bool {
    let Some(t) = st(h) else { return false };
    let (a, b) = t.sel();
    let mut s = plain_in(s, style(h) & ES_MULTILINE != 0);
    if limit {
        let room = t.limit.saturating_sub(t.ext_len() - (t.ext(b) - t.ext(a)) as usize);
        let need = s.len() + if t.v1 { s.iter().filter(|&&c| c == CR).count() } else { 0 };
        if need > room {
            let mut k = 0;
            let mut used = 0;
            while k < s.len() && used + 1 + (t.v1 && s[k] == CR) as usize <= room {
                used += 1 + (t.v1 && s[k] == CR) as usize;
                k += 1;
            }
            s.truncate(k);
            if t.event_mask != u32::MAX {
                command(h, EN_MAXTEXT);
            }
            if s.is_empty() && a == b {
                return false;
            }
        }
    }
    let Some(t) = st(h) else { return false };
    let cf = t.insert_cf(a, b);
    t.checkpoint(typing);
    t.doc.delete(a, b);
    t.doc.insert(a, &s, cf);
    t.edited(a, b, s.len());
    if t.doc.len() == 0 {
        t.doc.end_cf = cf;
    }
    let p = a + s.len();
    t.anchor = p;
    t.active = p;
    t.ins_cf = None;
    t.up_x = None;
    doc_changed(h);
    true
}

/// Replace [a, b) with a document (RTF in, paste of RTF).
fn replace_doc(h: u32, a: usize, b: usize, d: &Doc) {
    let Some(t) = st(h) else { return };
    t.checkpoint(false);
    t.doc.delete(a, b);
    t.doc.insert_doc(a, d);
    t.edited(a, b, d.len());
    let p = a + d.len();
    t.anchor = p;
    t.active = p;
    t.ins_cf = None;
    doc_changed(h);
}

/// Replace the whole text (WM_SETTEXT, EM_STREAMIN, EM_SETTEXTEX).
/// A document ending in a mark gives that mark to the last paragraph.
fn set_all(h: u32, mut d: Doc, keep_undo: bool) {
    let Some(t) = st(h) else { return };
    if keep_undo {
        t.checkpoint(false);
    } else {
        t.undo.clear();
        t.redo.clear();
    }
    let n = d.len();
    if n > 0 && d.text[n - 1] == CR {
        d.end_pf = d.pf[n - 1];
        d.end_cf = d.cf[n - 1];
        d.delete(n - 1, n);
    }
    let cfs = d.cfs.clone();
    t.edited(0, t.len(), d.len());
    t.doc.text.clear();
    t.doc.cf.clear();
    t.doc.pf.clear();
    t.doc.insert_doc(0, &d);
    t.doc.end_pf = t.doc.pf_id(&d.pfs[d.end_pf as usize]);
    t.doc.end_cf = t.doc.cf_id(&cfs[d.end_cf as usize]);
    t.anchor = 0;
    t.active = 0;
    t.ins_cf = None;
    t.xscroll = 0;
    t.yscroll = 0;
    doc_changed(h);
}

/// A plain text document in the default format.
fn plain_doc(t: &Rich, s: &[u16], multiline: bool) -> Doc {
    let mut d = Doc::new(t.doc.cfs[t.default_cf as usize].clone(), t.doc.pfs[t.doc.end_pf as usize].clone());
    let s = plain_in(s, multiline);
    d.insert(0, &s, 0);
    d
}

fn delete_range(h: u32, a: usize, b: usize, m: u32) -> bool {
    if a >= b || !may_change(h, a, b, m, 0, 0) {
        return false;
    }
    let Some(t) = st(h) else { return false };
    let cf = t.doc.cf[a];
    t.checkpoint(false);
    t.doc.delete(a, b);
    t.edited(a, b, 0);
    if t.doc.len() == 0 {
        t.doc.end_cf = cf;
    }
    t.anchor = a;
    t.active = a;
    t.ins_cf = None;
    doc_changed(h);
    true
}

fn readonly(h: u32) -> bool {
    style(h) & ES_READONLY != 0
}

// ---- Words ----

fn class(c: u16) -> u8 {
    match c {
        0x20 | 9 | 0xa0 => 0,
        CR | VT => 3,
        _ if (c as u8 as u16 == c && (c as u8).is_ascii_alphanumeric()) || c == b'_' as u16 || c == b'\'' as u16 || (c >= 0xc0 && c != 0xd7 && c != 0xf7) => 1,
        _ => 2,
    }
}

fn word_right(t: &Rich, mut i: usize) -> usize {
    let n = t.len();
    if i >= n {
        return n;
    }
    let c0 = class(t.doc.text[i]);
    if c0 == 3 {
        return i + 1;
    }
    while i < n && class(t.doc.text[i]) == c0 && c0 != 0 {
        i += 1;
    }
    while i < n && class(t.doc.text[i]) == 0 {
        i += 1;
    }
    i
}

fn word_left(t: &Rich, mut i: usize) -> usize {
    while i > 0 && class(t.doc.text[i - 1]) == 0 {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let c0 = class(t.doc.text[i - 1]);
    if c0 == 3 {
        return i - 1;
    }
    while i > 0 && class(t.doc.text[i - 1]) == c0 {
        i -= 1;
    }
    i
}

/// The word around a position (a double click's).
fn word_at(t: &Rich, i: usize) -> (usize, usize) {
    let n = t.len();
    if n == 0 {
        return (0, 0);
    }
    let i = i.min(n - 1);
    let c0 = class(t.doc.text[i]);
    if c0 == 3 {
        return (i, i + 1);
    }
    let mut a = i;
    while a > 0 && class(t.doc.text[a - 1]) == c0 {
        a -= 1;
    }
    let mut b = i;
    while b < n && class(t.doc.text[b]) == c0 {
        b += 1;
    }
    if c0 != 0 {
        while b < n && class(t.doc.text[b]) == 0 {
            b += 1;
        }
    }
    (a, b)
}

// ---- Clipboard ----

fn copy(h: u32) {
    let Some(t) = st(h) else { return };
    let (a, b) = t.sel();
    if a == b {
        return;
    }
    let s = t.text(a, b, true);
    let ends_mark = t.doc.text[b - 1] == CR;
    let r = rtf::write(&t.doc.slice(a, b), !ends_mark);
    let g = unsafe { GlobalAlloc(0x42, 2 * s.len() + 2) };
    if g == 0 {
        return;
    }
    let p = unsafe { GlobalLock(g) } as *mut u16;
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
        *p.add(s.len()) = 0;
        GlobalUnlock(g);
        if OpenClipboard(h) != 0 {
            EmptyClipboard();
            SetClipboardData(13, g);
            CloseClipboard();
        }
        CLIP = Some((s, r));
    }
}

fn clip_text(h: u32) -> Option<Vec<u16>> {
    unsafe {
        if OpenClipboard(h) == 0 {
            return None;
        }
        let g = GetClipboardData(13);
        let r = if g != 0 {
            let p = GlobalLock(g);
            let v = read_str(p, true);
            GlobalUnlock(g);
            Some(v)
        } else {
            None
        };
        CloseClipboard();
        r
    }
}

fn paste(h: u32) {
    if readonly(h) {
        unsafe { MessageBeep(0) };
        return;
    }
    let Some(s) = clip_text(h) else { return };
    let Some(t) = st(h) else { return };
    let (a, b) = t.sel();
    if !may_change(h, a, b, WM_PASTE, 0, 0) {
        return;
    }
    // Our own copy: paste it with its formats.
    #[allow(static_mut_refs)]
    let rich = unsafe { CLIP.as_ref() }.filter(|c| c.0 == s).map(|c| c.1.clone());
    let Some(t) = st(h) else { return };
    match rich {
        Some(r) if !t.plain_mode && style(h) & ES_MULTILINE != 0 => {
            let d = rtf::read(&r, &t.doc.cfs[t.insert_cf(a, b) as usize].clone());
            replace_doc(h, a, b, &d);
        }
        _ => {
            replace_sel_text(h, &s, false, true);
        }
    }
}

// ---- Character and paragraph formats in and out ----

/// Read a CHARFORMAT (A 60, W 92) or CHARFORMAT2 (A 84, W 116).
fn read_cf(p: usize) -> Option<(CharFmt, u32)> {
    if p == 0 {
        return None;
    }
    let size = rd32(p, 0);
    let wide = size == 92 || size == 116;
    let two = size == 84 || size == 116;
    if !matches!(size, 60 | 84 | 92 | 116) {
        return None;
    }
    let mut mask = rd32(p, 4);
    if !two {
        mask &= 0xf800_003f;
    }
    let mut f = CharFmt { effects: rd32(p, 8), height: rd32(p, 12) as i32, offset: rd32(p, 16) as i32, color: rd32(p, 20), charset: rd8(p, 24), pitch: rd8(p, 25), ..CharFmt::default() };
    f.face = if wide {
        (0..32).map(|i| rd16(p, 26 + 2 * i)).take_while(|&c| c != 0).collect()
    } else {
        (0..32).map(|i| rd8(p, 26 + i)).take_while(|&c| c != 0).map(ansi_to_wide).collect()
    };
    if two {
        let o = if wide { 90 } else { 58 };
        f.weight = rd16(p, o);
        f.back = rd32(p, o + 6);
        f.underline_type = rd8(p, o + 22);
    } else {
        f.weight = if f.effects & CFE_BOLD != 0 { 700 } else { 400 };
    }
    Some((f, mask))
}

fn write_cf(p: usize, f: &CharFmt, mask: u32) -> usize {
    if p == 0 {
        return 0;
    }
    let size = rd32(p, 0);
    let wide = size == 92 || size == 116;
    let two = size == 84 || size == 116;
    if !matches!(size, 60 | 84 | 92 | 116) {
        return 0;
    }
    let mask = if two { mask } else { mask & 0xf800_003f };
    let mut eff = f.effects & (CFM_EFFECTS | CFE_AUTOCOLOR | CFE_AUTOBACKCOLOR);
    if f.bold() {
        eff |= CFE_BOLD;
    }
    if !two {
        eff &= 0x3f | CFE_AUTOCOLOR;
    }
    wr32(p, 4, mask);
    wr32(p, 8, eff);
    wr32(p, 12, f.height as u32);
    wr32(p, 16, f.offset as u32);
    wr32(p, 20, f.color);
    wr8(p, 24, f.charset);
    wr8(p, 25, f.pitch);
    for i in 0..32 {
        let c = f.face.get(i).copied().unwrap_or(0);
        if wide {
            wr16(p, 26 + 2 * i, if i == 31 { 0 } else { c });
        } else {
            wr8(p, 26 + i, if i == 31 { 0 } else { wide_to_ansi(c) * (c != 0) as u8 });
        }
    }
    if two {
        let o = if wide { 90 } else { 58 };
        wr16(p, o, f.weight);
        wr16(p, o + 2, 0);
        wr32(p, o + 6, f.back);
        wr32(p, o + 10, 0x409);
        wr8(p, o + 22, if f.effects & CFE_UNDERLINE != 0 { f.underline_type.max(1) } else { 0 });
    }
    mask as usize
}

fn read_pf(p: usize) -> Option<(ParaFmt, u32)> {
    if p == 0 {
        return None;
    }
    let size = rd32(p, 0);
    if size != 156 && size != 188 {
        return None;
    }
    let mut mask = rd32(p, 4);
    if size == 156 {
        mask &= PFM_ALL | PFM_OFFSETINDENT;
    }
    let n = (rd16(p, 26) as usize).min(32);
    let mut f = ParaFmt {
        numbering: rd16(p, 8),
        start: rd32(p, 12) as i32,
        right: rd32(p, 16) as i32,
        offset: rd32(p, 20) as i32,
        align: rd16(p, 24),
        tabs: (0..n).map(|i| rd32(p, 28 + 4 * i) as i32).collect(),
        ..ParaFmt::default()
    };
    if size == 188 {
        f.before = rd32(p, 156) as i32;
        f.after = rd32(p, 160) as i32;
        f.line_spacing = rd32(p, 164) as i32;
        f.rule = rd8(p, 170);
    }
    if f.numbering > 1 {
        f.numbering = PFN_BULLET;
    }
    Some((f, mask))
}

fn write_pf(p: usize, f: &ParaFmt, mask: u32) -> usize {
    if p == 0 {
        return 0;
    }
    let size = rd32(p, 0);
    if size != 156 && size != 188 {
        return 0;
    }
    let mask = if size == 156 { mask & PFM_ALL } else { mask };
    wr32(p, 4, mask);
    wr16(p, 8, f.numbering);
    wr16(p, 10, 0);
    wr32(p, 12, f.start as u32);
    wr32(p, 16, f.right as u32);
    wr32(p, 20, f.offset as u32);
    wr16(p, 24, f.align);
    wr16(p, 26, f.tabs.len().min(32) as u16);
    for i in 0..32 {
        wr32(p, 28 + 4 * i, f.tabs.get(i).copied().unwrap_or(0) as u32);
    }
    if size == 188 {
        wr32(p, 156, f.before as u32);
        wr32(p, 160, f.after as u32);
        wr32(p, 164, f.line_spacing as u32);
        wr8(p, 170, f.rule);
    }
    mask as usize
}

fn get_char_format(h: u32, w: usize, l: usize) -> usize {
    let Some(t) = st(h) else { return 0 };
    if w & 1 == 0 {
        let f = t.doc.cfs[t.default_cf as usize].clone();
        return write_cf(l, &f, CFM_ALL2);
    }
    let (a, b) = t.sel();
    if a == b {
        let f = t.doc.cfs[t.insert_cf(a, b) as usize].clone();
        return write_cf(l, &f, CFM_ALL2);
    }
    let (f, mask) = char_format_of(t, a, b);
    write_cf(l, &f, mask)
}

/// The format of [a, b)'s first character and what all agree on.
fn char_format_of(t: &Rich, a: usize, b: usize) -> (CharFmt, u32) {
    let f = t.doc.cfs[t.doc.cf[a] as usize].clone();
    let mut mask = CFM_ALL2;
    let mut seen: Vec<u16> = Vec::new();
    for i in a..b {
        let id = t.doc.cf[i];
        if !seen.contains(&id) {
            seen.push(id);
            mask &= f.agree(&t.doc.cfs[id as usize]);
        }
    }
    (f, mask)
}

fn set_char_format(h: u32, w: usize, l: usize) -> usize {
    let Some((f, mask)) = read_cf(l) else { return 0 };
    let Some(t) = st(h) else { return 0 };
    if w & 4 != 0 {
        // SCF_ALL
        t.checkpoint(false);
        let n = t.len();
        t.doc.format_chars(0, n, &f, mask);
        let mut e = t.doc.cfs[t.doc.end_cf as usize].clone();
        e.apply(&f, mask);
        t.doc.end_cf = t.doc.cf_id(&e);
        let mut d = t.doc.cfs[t.default_cf as usize].clone();
        d.apply(&f, mask);
        t.default_cf = t.doc.cf_id(&d);
        t.ins_cf = None;
    } else if w & 1 != 0 {
        // SCF_SELECTION (SCF_WORD: the word at an empty selection)
        let (mut a, mut b) = t.sel();
        if a == b && w & 2 != 0 {
            (a, b) = word_at(t, a);
        }
        if a == b {
            let mut c = t.doc.cfs[t.insert_cf(a, b) as usize].clone();
            c.apply(&f, mask);
            let id = t.doc.cf_id(&c);
            t.ins_cf = Some(id);
            if t.len() == 0 {
                t.doc.end_cf = id;
            }
            relayout(h);
            place_caret(h);
            return 1;
        }
        t.checkpoint(false);
        t.doc.format_chars(a, b, &f, mask);
        if b >= t.len() {
            let mut e = t.doc.cfs[t.doc.end_cf as usize].clone();
            e.apply(&f, mask);
            t.doc.end_cf = t.doc.cf_id(&e);
        }
    } else {
        // SCF_DEFAULT: text in the default format takes the new one.
        let old = t.default_cf;
        let mut d = t.doc.cfs[old as usize].clone();
        d.apply(&f, mask);
        let new = t.doc.cf_id(&d);
        t.default_cf = new;
        for c in t.doc.cf.iter_mut() {
            if *c == old {
                *c = new;
            }
        }
        if t.doc.end_cf == old {
            t.doc.end_cf = new;
        }
        if t.ins_cf == Some(old) {
            t.ins_cf = Some(new);
        }
        relayout(h);
        invalidate(h);
        place_caret(h);
        return 1;
    }
    let Some(t) = st(h) else { return 0 };
    let m = t.modified;
    doc_changed(h);
    // A change of format is a change (EN_CHANGE), and modifies.
    let _ = m;
    1
}

fn get_para_format(h: u32, l: usize) -> usize {
    let Some(t) = st(h) else { return 0 };
    let (a, b) = t.sel();
    let (f, mask) = para_format_of(t, a, b);
    write_pf(l, &f, mask)
}

/// The same for the paragraphs [a, b) touches.
fn para_format_of(t: &Rich, a: usize, b: usize) -> (ParaFmt, u32) {
    let f = t.doc.pfs[t.doc.pf_at(a) as usize].clone();
    let mut mask = PFM_ALL2;
    let mut i = t.doc.para_start(a);
    loop {
        let e = t.doc.para_end(i);
        mask &= f.agree(&t.doc.pfs[t.doc.pf_at(i) as usize]);
        if e >= t.len() || e + 1 >= b.max(a + 1) {
            break;
        }
        i = e + 1;
    }
    (f, mask)
}

fn set_para_format(h: u32, l: usize) -> usize {
    let Some((f, mask)) = read_pf(l) else { return 0 };
    let Some(t) = st(h) else { return 0 };
    let (a, b) = t.sel();
    t.checkpoint(false);
    t.doc.format_paras(a, b, &f, mask);
    doc_changed(h);
    1
}

// ---- Streams ----

type StreamCb = unsafe extern "stdcall" fn(usize, *mut u8, i32, *mut i32) -> u32;

fn stream_in(h: u32, w: u32, l: usize) -> usize {
    if l == 0 {
        return 0;
    }
    let cookie = rdp(l, 0);
    let cb = rdp(l, at(8, 12));
    if cb == 0 {
        return 0;
    }
    let f: StreamCb = unsafe { core::mem::transmute(cb) };
    let mut data = Vec::new();
    let mut buf = alloc::vec![0u8; 4096];
    wr32(l, crate::PTR, 0);
    loop {
        let mut n: i32 = 0;
        let e = unsafe { f(cookie, buf.as_mut_ptr(), buf.len() as i32, &mut n) };
        if e != 0 {
            wr32(l, crate::PTR, e);
            break;
        }
        if n <= 0 {
            break;
        }
        data.extend_from_slice(&buf[..(n as usize).min(buf.len())]);
        if data.len() > 64 << 20 {
            break;
        }
    }
    let Some(t) = st(h) else { return 0 };
    let multiline = style(h) & ES_MULTILINE != 0;
    let rtf_in = w & 3 != SF_TEXT && rtf::is_rtf(&data);
    let sel = w & SFF_SELECTION != 0;
    let (a, b) = t.sel();
    let base = if sel { t.doc.cfs[t.insert_cf(a, b) as usize].clone() } else { t.doc.cfs[t.default_cf as usize].clone() };
    let mut d = if rtf_in {
        rtf::read(&data, &base)
    } else {
        let s: Vec<u16> = if w & SF_UNICODE != 0 { data.chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect() } else { data.iter().map(|&c| ansi_to_wide(c)).collect() };
        let mut d = Doc::new(base.clone(), t.doc.pfs[t.doc.pf_at(a) as usize].clone());
        d.insert(0, &plain_in(&s, multiline), 0);
        d.end_cf = 0;
        d
    };
    if !multiline && let Some(p) = d.text.iter().position(|&c| c == CR) {
        d.delete(p, d.len());
    }
    let n = d.len() + if t.v1 { d.text.iter().filter(|&&c| c == CR).count() } else { 0 };
    if sel {
        replace_doc(h, a, b, &d);
    } else {
        set_all(h, d, false);
        if let Some(t) = st(h) {
            t.modified = false;
        }
    }
    n as usize
}

fn stream_out(h: u32, w: u32, l: usize) -> usize {
    if l == 0 {
        return 0;
    }
    let Some(t) = st(h) else { return 0 };
    let cookie = rdp(l, 0);
    let cb = rdp(l, at(8, 12));
    if cb == 0 {
        return 0;
    }
    let f: StreamCb = unsafe { core::mem::transmute(cb) };
    let (a, b) = if w & SFF_SELECTION != 0 { t.sel() } else { (0, t.len()) };
    let data: Vec<u8> = if w & 3 == SF_TEXT || t.plain_mode && w & 3 != SF_TEXT && false {
        let s = t.text(a, b, true);
        if w & SF_UNICODE != 0 { s.iter().flat_map(|c| c.to_le_bytes()).collect() } else { s.iter().map(|&c| wide_to_ansi(c)).collect() }
    } else {
        let frag = w & SFF_SELECTION != 0 && !(b > a && t.doc.text[b - 1] == CR) && b < t.len();
        rtf::write(&t.doc.slice(a, b), frag)
    };
    wr32(l, crate::PTR, 0);
    let mut off = 0;
    while off < data.len() {
        let k = (data.len() - off).min(4096);
        let mut chunk = data[off..off + k].to_vec();
        let mut n: i32 = 0;
        let e = unsafe { f(cookie, chunk.as_mut_ptr(), k as i32, &mut n) };
        if e != 0 {
            wr32(l, crate::PTR, e);
            break;
        }
        if n <= 0 {
            break;
        }
        off += (n as usize).min(k);
    }
    off as usize
}

// ---- Printing (EM_FORMATRANGE) ----

fn format_range(h: u32, w: u32, l: usize) -> usize {
    if l == 0 {
        return 0;
    }
    let Some(t) = st(h) else { return 0 };
    let hdc = rdp(l, 0) as u32;
    if hdc == 0 {
        return 0;
    }
    let dpix = unsafe { GetDeviceCaps(hdc, 88) }.max(1);
    let dpiy = unsafe { GetDeviceCaps(hdc, 90) }.max(1);
    let rc = unsafe { ((l + at(8, 16)) as *const Rect).read_unaligned() };
    let (cmin, cmax) = (rd32(l, at(40, 48)) as i32, rd32(l, at(44, 52)) as i32);
    let from = t.int(cmin.max(0));
    let to = if cmax < 0 { t.len() } else { t.int(cmax) };
    let r = Rect::new(twips(rc.l, dpix), twips(rc.t, dpiy), twips(rc.r, dpix), twips(rc.b, dpiy));
    let mut fonts = Fonts::new(dpix, dpiy);
    let mut lines = layout::layout(&t.doc, &mut fonts, hdc, from, &Frame { wrap: Some((r.r - r.l).max(8)) }, Some(r.b - r.t));
    lines.retain(|ln| ln.start < to || (ln.start == to && to == t.len() && ln.start == from));
    let end = lines.last().map_or(from, |ln| ln.end.min(to).max(ln.text_end.min(to)));
    let end = if lines.last().is_some_and(|ln| ln.end >= t.len()) { t.len() } else { end };
    if w != 0 {
        let saved = unsafe { SaveDC(hdc) };
        unsafe { IntersectClipRect(hdc, r.l, r.t, r.r, r.b) };
        let look = Look { sel: (0, 0), show_sel: false, text: 0, hilite: 0, hilite_text: 0 };
        layout::draw(&t.doc, &mut fonts, hdc, &lines, r.l, r.t, r.t, r.b, &look);
        unsafe { RestoreDC(hdc, saved) };
    }
    // The bottom of what was laid out goes back in rc.
    let bottom = lines.last().map_or(0, |ln| ln.y + ln.h);
    wr32(l, at(20, 28), (rc.t + bottom * 1440 / dpiy) as u32);
    t.ext(end) as usize
}

// ---- Painting ----

fn paint(h: u32, given: u32) {
    let Some(t) = st(h) else { return };
    let mut ps: PaintStruct = [0; at(16, 9)];
    let hdc = if given != 0 { given } else { unsafe { BeginPaint(h, &mut ps) } };
    if hdc == 0 {
        return;
    }
    let c = client(h);
    let (cw, ch) = (c.r - c.l, c.b - c.t);
    let enabled = unsafe { IsWindowEnabled(h) } != 0;
    let bk = if !enabled { sys(COLOR_BTNFACE) } else { t.bk.unwrap_or_else(|| sys(COLOR_WINDOW)) };
    let mem = unsafe { CreateCompatibleDC(hdc) };
    let bmp = if mem != 0 && cw > 0 && ch > 0 { unsafe { CreateCompatibleBitmap(hdc, cw, ch) } } else { 0 };
    let (dc, old) = if bmp != 0 { (mem, unsafe { SelectObject(mem, bmp) }) } else { (hdc, 0) };
    layout::fill(dc, &c, bk);
    let r = format_rect(h, t);
    let saved = unsafe { SaveDC(dc) };
    unsafe { IntersectClipRect(dc, r.l, r.t, r.r, r.b) };
    let show_sel = t.focused || !t.hide_sel;
    let look = Look {
        sel: t.sel(),
        show_sel,
        text: if enabled { sys(COLOR_WINDOWTEXT) } else { sys(COLOR_GRAYTEXT) },
        hilite: sys(COLOR_HIGHLIGHT),
        hilite_text: sys(COLOR_HIGHLIGHTTEXT),
    };
    let lines = core::mem::take(&mut t.lines);
    layout::draw(&t.doc, &mut t.fonts, dc, &lines, r.l - t.xscroll, r.t - t.yscroll, r.t, r.b, &look);
    t.lines = lines;
    unsafe { RestoreDC(dc, saved) };
    if bmp != 0 {
        unsafe {
            BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, 0x00cc_0020);
            SelectObject(mem, old);
            DeleteObject(bmp);
        }
    }
    if mem != 0 {
        unsafe { DeleteDC(mem) };
    }
    if given == 0 {
        unsafe { EndPaint(h, &ps) };
    }
}

// ---- Keys and mouse ----

fn key_down(h: u32, vk: u32) -> bool {
    let shift = unsafe { GetKeyState(VK_SHIFT) } < 0;
    let ctrl = unsafe { GetKeyState(VK_CONTROL) } < 0;
    let alt = unsafe { GetKeyState(VK_MENU) } < 0;
    let Some(t) = st(h) else { return false };
    let n = t.len();
    let (a, b) = t.sel();
    let act = t.active;
    let to: Option<usize>;
    let mut keep_x = false;
    let multiline = style(h) & ES_MULTILINE != 0;
    match vk {
        VK_LEFT => {
            to = Some(if !shift && a != b { a } else if ctrl { word_left(t, act) } else { act.saturating_sub(1) });
        }
        VK_RIGHT => {
            to = Some(if !shift && a != b { b } else if ctrl { word_right(t, act) } else { (act + 1).min(n) });
        }
        VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT if multiline => {
            let k = t.line_of(act);
            let (x, _, _) = pos_xy(h, act);
            let Some(t) = st(h) else { return false };
            let x = *t.up_x.get_or_insert(x);
            let r = format_rect(h, t);
            let target = match vk {
                VK_UP => k.checked_sub(1),
                VK_DOWN => (k + 1 < t.lines.len()).then_some(k + 1),
                _ => {
                    let page = (r.b - r.t).max(1);
                    let y = t.lines[k].y + if vk == VK_PRIOR { -page } else { page };
                    let j = t.lines.partition_point(|l| l.y + l.h <= y).min(t.lines.len() - 1);
                    let dy = t.lines[j].y as i64 - t.lines[k].y as i64;
                    let ys = t.yscroll;
                    set_scroll(h, ys + dy as i32, st(h).map_or(0, |t| t.xscroll));
                    Some(j)
                }
            };
            let Some(t) = st(h) else { return false };
            to = Some(match target {
                Some(j) => {
                    let y = t.lines[j].y - t.yscroll + r.t + 1;
                    hit(h, x, y)
                }
                None if vk == VK_UP || vk == VK_PRIOR => 0,
                None => n,
            });
            keep_x = true;
        }
        VK_HOME => {
            to = Some(if ctrl {
                0
            } else {
                let k = t.line_of(act);
                t.lines[k].start
            });
        }
        VK_END => {
            to = Some(if ctrl {
                n
            } else {
                let k = t.line_of(act);
                let l = t.lines[k];
                if !l.hard_end() && l.end < n { l.end - 1 } else { l.text_end }
            });
        }
        VK_DELETE => {
            if shift && !ctrl {
                if !readonly(h) {
                    copy(h);
                    let (a, b) = st(h).map_or((0, 0), |t| t.sel());
                    delete_range(h, a, b, WM_CUT);
                }
                return true;
            }
            if readonly(h) {
                unsafe { MessageBeep(0) };
                return true;
            }
            if a != b {
                delete_range(h, a, b, WM_KEYDOWN);
            } else {
                let e = if ctrl { word_right(t, a) } else { (a + 1).min(n) };
                delete_range(h, a, e, WM_KEYDOWN);
            }
            return true;
        }
        VK_INSERT => {
            if ctrl && !shift {
                copy(h);
            } else if shift && !ctrl {
                paste(h);
            }
            return true;
        }
        _ if ctrl && !alt => {
            match vk as u8 {
                b'A' => set_sel(h, 0, n),
                b'C' => copy(h),
                b'X' => {
                    if !readonly(h) {
                        copy(h);
                        delete_range(h, a, b, WM_CUT);
                    }
                }
                b'V' => paste(h),
                b'Z' => {
                    undo(h);
                }
                b'Y' => {
                    redo(h);
                }
                _ => return false,
            }
            return true;
        }
        _ => return false,
    }
    let Some(t) = st(h) else { return true };
    if !keep_x {
        t.up_x = None;
    }
    t.typing = false;
    if let Some(p) = to {
        let anchor = if shift { t.anchor } else { p };
        set_sel(h, anchor, p);
        scroll_caret(h);
        place_caret(h);
    }
    true
}

fn char_in(h: u32, c: u16) {
    let ctrl = unsafe { GetKeyState(VK_CONTROL) } < 0;
    if readonly(h) {
        if c >= 0x20 || c == 8 || c == 13 {
            unsafe { MessageBeep(0) };
        }
        return;
    }
    let Some(t) = st(h) else { return };
    let (a, b) = t.sel();
    match c {
        8 => {
            // Backspace (Ctrl: the word before).
            if a != b {
                delete_range(h, a, b, WM_CHAR);
            } else if a > 0 {
                let s = if ctrl { word_left(t, a) } else { a - 1 };
                delete_range(h, s, a, WM_CHAR);
            }
        }
        0x7f => {
            if a == b && a > 0 {
                let s = word_left(t, a);
                delete_range(h, s, a, WM_CHAR);
            }
        }
        13 | 10 => {
            if style(h) & ES_MULTILINE != 0 && may_change(h, a, b, WM_CHAR, c as usize, 0) {
                replace_sel_text(h, &[CR], false, true);
            }
        }
        9 => {
            if may_change(h, a, b, WM_CHAR, 9, 0) {
                replace_sel_text(h, &[9], true, true);
            }
        }
        0..0x20 => {}
        _ => {
            if may_change(h, a, b, WM_CHAR, c as usize, 0) {
                replace_sel_text(h, &[c], true, true);
            }
        }
    }
}

fn undo(h: u32) -> usize {
    let Some(t) = st(h) else { return 0 };
    let Some(s) = t.undo.pop() else { return 0 };
    let cur = t.snap();
    t.redo.push(cur);
    t.restore(s);
    t.typing = false;
    t.ins_cf = None;
    doc_changed(h);
    1
}

fn redo(h: u32) -> usize {
    let Some(t) = st(h) else { return 0 };
    let Some(s) = t.redo.pop() else { return 0 };
    let cur = t.snap();
    t.undo.push(cur);
    t.restore(s);
    t.typing = false;
    t.ins_cf = None;
    doc_changed(h);
    1
}

fn mouse_to(h: u32, x: i32, y: i32) {
    let p = hit(h, x, y);
    let Some(t) = st(h) else { return };
    match t.word_drag {
        Some((wa, wb)) => {
            let (pa, pb) = word_at(t, p);
            if p < wa {
                set_sel(h, wb, pa);
            } else {
                set_sel(h, wa, pb.max(wb));
            }
        }
        None => {
            let anchor = t.anchor;
            set_sel(h, anchor, p);
        }
    }
    scroll_caret(h);
    place_caret(h);
}

/// Text out of a message into a caller's buffer (A or W), with a NUL;
/// `max` characters with the NUL. Returns the characters copied.
fn put_str(buf: usize, max: usize, s: &[u16], wide: bool, nul: bool) -> usize {
    if buf == 0 || max == 0 {
        return 0;
    }
    let n = if nul { s.len().min(max - 1) } else { s.len().min(max) };
    for (i, &c) in s[..n].iter().enumerate() {
        if wide {
            wr16(buf, 2 * i, c);
        } else {
            wr8(buf, i, wide_to_ansi(c));
        }
    }
    if nul {
        if wide {
            wr16(buf, 2 * n, 0);
        } else {
            wr8(buf, n, 0);
        }
    }
    n
}

/// The first (or, upwards, the last) place of `pat` inside [lo, hi).
fn find_in(t: &Rich, pat: &[u16], lo: usize, hi: usize, flags: u32, down: bool) -> Option<usize> {
    let fold = |c: u16| -> u16 {
        if flags & FR_MATCHCASE != 0 {
            c
        } else if (b'A' as u16..=b'Z' as u16).contains(&c) || ((0xc0..=0xde).contains(&c) && c != 0xd7) {
            c + 32
        } else {
            c
        }
    };
    let text = &t.doc.text;
    let is_at = |i: usize| -> bool {
        if i + pat.len() > hi {
            return false;
        }
        if !pat.iter().enumerate().all(|(k, &c)| fold(text[i + k]) == fold(c)) {
            return false;
        }
        if flags & FR_WHOLEWORD != 0 {
            let before = i == 0 || class(text[i - 1]) != 1;
            let after = i + pat.len() >= text.len() || class(text[i + pat.len()]) != 1;
            return before && after;
        }
        true
    };
    if down { (lo..hi.saturating_sub(pat.len() - 1).max(lo)).find(|&i| is_at(i)) } else { (lo..hi.saturating_sub(pat.len() - 1).max(lo)).rev().find(|&i| is_at(i)) }
}

fn find_text(h: u32, flags: u32, p: usize, wide: bool, ex: bool) -> usize {
    let Some(t) = st(h) else { return usize::MAX };
    if p == 0 {
        return usize::MAX;
    }
    let (cmin, cmax) = (rd32(p, 0) as i32, rd32(p, 4) as i32);
    let pat = plain_in(&read_str(rdp(p, 8), wide), true);
    if pat.is_empty() {
        return usize::MAX;
    }
    let down = t.v1 || flags & FR_DOWN != 0;
    let lo_e = if down { cmin } else if cmax < 0 { 0 } else { cmax.min(cmin) };
    let hi_e = if down { cmax } else { cmin };
    let lo = t.int(lo_e.max(0));
    let hi = if hi_e < 0 { t.len() } else { t.int(hi_e) }.max(lo);
    let found = find_in(t, &pat, lo, hi, flags, down);
    let Some(i) = found else {
        if ex {
            wr32(p, at(12, 16), u32::MAX);
            wr32(p, at(16, 20), u32::MAX);
        }
        return usize::MAX;
    };
    let (a, b) = (t.ext(i), t.ext(i + pat.len()));
    if ex {
        wr32(p, at(12, 16), a as u32);
        wr32(p, at(16, 20), b as u32);
    }
    a as usize
}

fn line_index(t: &Rich, line: i32) -> i32 {
    let k = if line < 0 { t.line_of(t.active) } else { line as usize };
    match t.lines.get(k) {
        Some(l) => t.ext(l.start),
        None => -1,
    }
}

fn line_length(t: &Rich, cp: i32) -> i32 {
    let len_of = |l: &Line| t.ext(l.text_end) - t.ext(l.start);
    if cp < 0 {
        let (a, b) = t.sel();
        let la = t.lines[t.line_of(a)];
        let lb = t.lines[t.line_of(b)];
        if a == b {
            return len_of(&la);
        }
        return (t.ext(a) - t.ext(la.start)) + (t.ext(lb.text_end) - t.ext(b)).max(0);
    }
    let i = t.int(cp);
    let l = t.lines[t.line_of(i)];
    len_of(&l)
}

fn get_line(t: &Rich, line: i32, buf: usize, wide: bool) -> usize {
    let Some(l) = t.lines.get(line.max(0) as usize).copied() else { return 0 };
    if buf == 0 {
        return 0;
    }
    let max = rd16(buf, 0) as usize;
    let s = t.text(l.start, l.end, t.v1);
    put_str(buf, max, &s, wide, false)
}

fn new_state(h: u32, v1: bool) -> Rich {
    let (dpix, dpiy) = screen_dpi();
    let s = style(h);
    let font = unsafe { GetStockObject(17) }; // DEFAULT_GUI_FONT
    let cf = cf_of_font(font, dpiy);
    let mut pf = ParaFmt::default();
    if s & ES_CENTER != 0 {
        pf.align = PFA_CENTER;
    } else if s & ES_RIGHT != 0 {
        pf.align = PFA_RIGHT;
    }
    Rich {
        v1,
        doc: Doc::new(cf, pf),
        default_cf: 0,
        anchor: 0,
        active: 0,
        ins_cf: None,
        lines: Vec::new(),
        marks: Vec::new(),
        fonts: Fonts::new(dpix, dpiy),
        yscroll: 0,
        xscroll: 0,
        margins: (0, 0),
        rect: None,
        event_mask: 0,
        limit: DEFAULT_LIMIT,
        bk: None,
        modified: false,
        hide_sel: s & ES_NOHIDESEL == 0,
        focused: false,
        redraw: true,
        undo: Vec::new(),
        redo: Vec::new(),
        typing: false,
        undo_limit: 100,
        target: None,
        font: 0,
        dragging: false,
        word_drag: None,
        up_x: None,
        options: if s & ES_READONLY != 0 { ECO_READONLY } else { 0 },
        plain_mode: false,
        sel_was: (0, 0),
        changed: false,
        no_undo: false,
        tom: core::ptr::null_mut(),
        ranges: Vec::new(),
        range_uses: Vec::new(),
        freeze: 0,
        undo_group: 0,
        undo_off: false,
    }
}

fn def(h: u32, m: u32, w: usize, l: usize, wide: bool) -> usize {
    unsafe { if wide { DefWindowProcW(h, m, w, l) } else { DefWindowProcA(h, m, w, l) } }
}

/// RICHEDIT: RichEdit 1.0, ANSI.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2RichProc10(h: u32, m: u32, w: usize, l: usize) -> usize {
    proc_(h, m, w, l, true, false)
}

/// RichEdit20A.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2RichProcA(h: u32, m: u32, w: usize, l: usize) -> usize {
    proc_(h, m, w, l, false, false)
}

/// RichEdit20W.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2RichProcW(h: u32, m: u32, w: usize, l: usize) -> usize {
    proc_(h, m, w, l, false, true)
}

fn proc_(h: u32, m: u32, w: usize, l: usize, v1: bool, wide: bool) -> usize {
    if m == WM_NCCREATE {
        let t = Box::new(new_state(h, v1));
        unsafe { SetWindowLongPtrW(h, 0, Box::into_raw(t) as usize) };
        relayout(h);
        return def(h, m, w, l, wide);
    }
    if m == WM_NCDESTROY {
        let p = unsafe { SetWindowLongPtrW(h, 0, 0) } as *mut Rich;
        if !p.is_null() {
            tom::gone(unsafe { (*p).tom });
            drop(unsafe { Box::from_raw(p) });
        }
        return def(h, m, w, l, wide);
    }
    let Some(t) = st(h) else { return def(h, m, w, l, wide) };
    // EN_MSGFILTER: the parent may see keys and mouse first.
    if (t.event_mask & ENM_KEYEVENTS != 0 && (WM_KEYDOWN..=0x108).contains(&m)) || (t.event_mask & ENM_MOUSEEVENTS != 0 && (WM_MOUSEMOVE..=0x20d).contains(&m)) {
        if notify(h, EN_MSGFILTER, &message(m, w, l)) != 0 {
            return 0;
        }
    }
    let r = handle(h, m, w, l, wide);
    flush(h);
    r
}

fn handle(h: u32, m: u32, w: usize, l: usize, wide: bool) -> usize {
    let Some(t) = st(h) else { return 0 };
    match m {
        WM_CREATE => {
            if l != 0 {
                let name = rdp(l, at(36, 56)); // lpszName
                if name >> 16 != 0 {
                    let s = read_str(name, wide);
                    if !s.is_empty() {
                        let d = plain_doc(t, &s, style(h) & ES_MULTILINE != 0);
                        set_all(h, d, false);
                        if let Some(t) = st(h) {
                            t.modified = false;
                            t.changed = false;
                        }
                    }
                }
            }
            relayout(h);
            0
        }
        WM_SIZE => {
            relayout(h);
            invalidate(h);
            place_caret(h);
            0
        }
        WM_PAINT => {
            paint(h, w as u32);
            0
        }
        WM_PRINTCLIENT => {
            paint(h, w as u32);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SETFOCUS => {
            t.focused = true;
            place_caret(h);
            invalidate(h);
            command(h, EN_SETFOCUS);
            0
        }
        WM_KILLFOCUS => {
            t.focused = false;
            unsafe { DestroyCaret() };
            invalidate(h);
            command(h, EN_KILLFOCUS);
            0
        }
        WM_ENABLE | WM_STYLECHANGED => {
            invalidate(h);
            relayout(h);
            def(h, m, w, l, wide)
        }
        WM_SETREDRAW => {
            t.redraw = w != 0;
            if w != 0 {
                invalidate(h);
            }
            0
        }
        WM_GETDLGCODE => {
            let mut c = 0x80 | 0x8 | 0x1; // WANTCHARS, HASSETSEL, WANTARROWS
            if style(h) & ES_MULTILINE != 0 {
                c |= 0x4; // WANTALLKEYS
            }
            c
        }
        WM_SETFONT => {
            t.font = w as u32;
            let f = cf_of_font(t.font, t.fonts.dpiy);
            let id = t.doc.cf_id(&f);
            t.default_cf = id;
            for c in t.doc.cf.iter_mut() {
                *c = id;
            }
            t.doc.end_cf = id;
            t.ins_cf = None;
            relayout(h);
            if l & 0xffff != 0 {
                invalidate(h);
            }
            place_caret(h);
            0
        }
        WM_GETFONT => crate::handle(t.font),
        WM_SETTEXT => {
            let s = read_str(l, wide);
            let mut bytes: Vec<u8> = Vec::new();
            if s.len() > 5 && s.iter().take(6).all(|&c| c < 0x80) {
                bytes = s.iter().map(|&c| wide_to_ansi(c)).collect();
            }
            let d = if rtf::is_rtf(&bytes) { rtf::read(&bytes, &t.doc.cfs[t.default_cf as usize].clone()) } else { plain_doc(t, &s, style(h) & ES_MULTILINE != 0) };
            set_all(h, d, false);
            if let Some(t) = st(h) {
                t.modified = false;
            }
            1
        }
        WM_GETTEXT => {
            let s = t.text(0, t.len(), true);
            put_str(l, w, &s, wide, true)
        }
        WM_GETTEXTLENGTH => t.text(0, t.len(), true).len() as usize,
        WM_KEYDOWN => {
            if key_down(h, w as u32) { 0 } else { def(h, m, w, l, wide) }
        }
        WM_CHAR => {
            let c = if wide { w as u16 } else { ansi_to_wide(w as u8) };
            let ctrl = unsafe { GetKeyState(VK_CONTROL) } < 0;
            // Ctrl+letters were keys (WM_KEYDOWN).
            if ctrl && c < 0x20 && c != 8 && c != 13 && c != 10 && c != 9 {
                return 0;
            }
            char_in(h, c);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            unsafe { SetFocus(h) };
            let (x, y) = (lo(l), hi(l));
            let p = hit(h, x, y);
            let Some(t) = st(h) else { return 0 };
            t.up_x = None;
            t.typing = false;
            if m == WM_LBUTTONDBLCLK {
                let (a, b) = word_at(t, p);
                t.word_drag = Some((a, b));
                set_sel(h, a, b);
            } else {
                t.word_drag = None;
                let shift = w & 4 != 0;
                let anchor = if shift { t.anchor } else { p };
                set_sel(h, anchor, p);
            }
            let Some(t) = st(h) else { return 0 };
            t.dragging = true;
            unsafe {
                SetCapture(h);
                SetTimer(h, 1, 60, 0);
            }
            place_caret(h);
            0
        }
        WM_MOUSEMOVE => {
            if t.dragging && unsafe { GetCapture() } == h {
                mouse_to(h, lo(l), hi(l));
            }
            0
        }
        WM_LBUTTONUP => {
            if t.dragging {
                t.dragging = false;
                unsafe {
                    KillTimer(h, 1);
                    ReleaseCapture();
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if t.dragging {
                t.dragging = false;
                unsafe { KillTimer(h, 1) };
            }
            0
        }
        WM_TIMER => {
            if w == 1 && t.dragging {
                let mut p = [0i32; 2];
                unsafe {
                    GetCursorPos(&mut p);
                    ScreenToClient(h, &mut p);
                }
                let r = format_rect(h, t);
                if p[1] < r.t || p[1] >= r.b || p[0] < r.l || p[0] >= r.r {
                    mouse_to(h, p[0], p[1]);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let d = hi(w);
            let lh = t.lines.first().map_or(16, |l| l.h.max(1));
            let (y, x) = (t.yscroll, t.xscroll);
            set_scroll(h, y - d * 3 * lh / 120, x);
            0
        }
        WM_VSCROLL | WM_HSCROLL => {
            let vert = m == WM_VSCROLL;
            let r = format_rect(h, t);
            let (y, x) = (t.yscroll, t.xscroll);
            let k = t.lines.partition_point(|ln| ln.y + ln.h <= t.yscroll);
            let line = t.lines.get(k).map_or(16, |ln| ln.h.max(1));
            let page = if vert { (r.b - r.t).max(1) } else { (r.r - r.l).max(1) };
            let cur = if vert { y } else { x };
            let mut si = [28u32, 0x10, 0, 0, 0, 0, 0];
            let pos = match w & 0xffff {
                0 => {
                    if vert {
                        t.lines.get(k.saturating_sub(1)).map_or(0, |ln| if ln.y < cur { ln.y } else { cur - line })
                    } else {
                        cur - 16
                    }
                }
                1 => {
                    if vert {
                        t.lines.get(k + 1).map_or(cur + line, |ln| ln.y)
                    } else {
                        cur + 16
                    }
                }
                2 => cur - page,
                3 => cur + page,
                4 | 5 => {
                    unsafe { GetScrollInfo(h, if vert { 1 } else { 0 }, &mut si) };
                    si[6] as i32
                }
                6 => 0,
                7 => i32::MAX / 2,
                _ => cur,
            };
            if vert {
                set_scroll(h, pos, x);
            } else {
                set_scroll(h, y, pos);
            }
            0
        }
        WM_SETCURSOR => {
            if l & 0xffff == 1 {
                // HTCLIENT
                unsafe { SetCursor(LoadCursorW(0, 32513)) };
                return 1;
            }
            def(h, m, w, l, wide)
        }
        WM_CUT => {
            if !readonly(h) {
                copy(h);
                let (a, b) = t.sel();
                delete_range(h, a, b, WM_CUT);
            }
            0
        }
        WM_COPY => {
            copy(h);
            0
        }
        WM_PASTE | EM_PASTESPECIAL => {
            paste(h);
            0
        }
        WM_CLEAR => {
            if !readonly(h) {
                let (a, b) = t.sel();
                delete_range(h, a, b, WM_CLEAR);
            }
            0
        }
        WM_UNDO | EM_UNDO => undo(h),
        EM_REDO => redo(h),
        EM_CANUNDO => !t.undo.is_empty() as usize,
        EM_CANREDO => !t.redo.is_empty() as usize,
        EM_GETUNDONAME | EM_GETREDONAME => 0,
        EM_EMPTYUNDOBUFFER => {
            t.undo.clear();
            t.redo.clear();
            0
        }
        EM_STOPGROUPTYPING => {
            t.typing = false;
            0
        }
        EM_SETUNDOLIMIT => {
            t.undo_limit = w;
            while t.undo.len() > t.undo_limit {
                t.undo.remove(0);
            }
            w
        }
        EM_GETSEL => {
            let (a, b) = t.sel();
            let (a, b) = (t.ext(a) as u32, t.ext(b) as u32);
            if w != 0 {
                wr32(w, 0, a);
            }
            if l != 0 {
                wr32(l, 0, b);
            }
            if a > 0xffff || b > 0xffff { usize::MAX } else { (a | b << 16) as usize }
        }
        EM_SETSEL => {
            let (s, e) = (w as i32, l as i32);
            if s == -1 {
                let a = t.active;
                set_sel(h, a, a);
            } else if s == 0 && e == -1 {
                let n = t.len();
                set_sel(h, 0, n);
            } else {
                let (a, b) = (t.int(s), t.int(e));
                set_sel(h, a, b);
            }
            0
        }
        EM_EXGETSEL => {
            let (a, b) = t.sel();
            if l != 0 {
                wr32(l, 0, t.ext(a) as u32);
                wr32(l, 4, t.ext(b) as u32);
            }
            0
        }
        EM_EXSETSEL => {
            if l == 0 {
                return 0;
            }
            let (s, e) = (rd32(l, 0) as i32, rd32(l, 4) as i32);
            if s == -1 {
                let a = t.active;
                set_sel(h, a, a);
            } else if s == 0 && e == -1 {
                let n = t.len();
                set_sel(h, 0, n);
            } else {
                let (a, b) = (t.int(s), t.int(e));
                set_sel(h, a, b);
            }
            let Some(t) = st(h) else { return 0 };
            t.ext(t.sel().1) as usize
        }
        EM_REPLACESEL => {
            let s = read_str(l, wide);
            let (a, b) = t.sel();
            if !may_change(h, a, b, m, w, l) {
                return 0;
            }
            if let Some(t) = st(h) {
                t.typing = false;
                t.no_undo = w == 0;
            }
            replace_sel_text(h, &s, false, true);
            if let Some(t) = st(h) {
                t.no_undo = false;
            }
            0
        }
        EM_GETLINECOUNT => t.lines.len() as usize,
        EM_LINEINDEX => line_index(t, w as i32) as usize,
        EM_LINELENGTH => line_length(t, w as i32) as usize,
        EM_GETLINE => get_line(t, w as i32, l, wide),
        EM_LINEFROMCHAR | EM_EXLINEFROMCHAR => {
            let cp = if m == EM_LINEFROMCHAR { w as i32 } else { l as i32 };
            let i = if cp < 0 { t.sel().0 } else { t.int(cp) };
            t.line_of(i)
        }
        EM_GETFIRSTVISIBLELINE => t.lines.partition_point(|ln| ln.y + ln.h <= t.yscroll) as usize,
        EM_LINESCROLL => {
            let k = t.lines.partition_point(|ln| ln.y + ln.h <= t.yscroll) as i32;
            let j = (k + l as i32).clamp(0, t.lines.len() as i32 - 1);
            let y = t.lines.get(j as usize).map_or(0, |ln| ln.y);
            let x = t.xscroll + (w as i32) * 8;
            set_scroll(h, y, x);
            1
        }
        EM_SCROLL => {
            let before = t.lines.partition_point(|ln| ln.y + ln.h <= t.yscroll) as i32;
            if w <= 3 {
                handle(h, WM_VSCROLL, w, 0, wide);
            }
            let Some(t) = st(h) else { return 0 };
            let after = t.lines.partition_point(|ln| ln.y + ln.h <= t.yscroll) as i32;
            ((after - before) as u16 as usize) | 1 << 16
        }
        EM_SCROLLCARET => {
            scroll_caret(h);
            place_caret(h);
            0
        }
        EM_GETTHUMB => t.yscroll as usize,
        EM_GETMODIFY => t.modified as usize,
        EM_SETMODIFY => {
            t.modified = w != 0;
            0
        }
        EM_SETREADONLY => {
            let s = style(h);
            unsafe { SetWindowLongW(h, GWL_STYLE, if w != 0 { s | ES_READONLY } else { s & !ES_READONLY }) };
            if let Some(t) = st(h) {
                t.options = if w != 0 { t.options | ECO_READONLY } else { t.options & !ECO_READONLY };
            }
            1
        }
        EM_SETOPTIONS => {
            let l = l as u32;
            t.options = match w {
                1 => l,
                2 => t.options | l,
                3 => t.options & l,
                4 => t.options ^ l,
                _ => t.options,
            };
            let ro = t.options & ECO_READONLY != 0;
            let s = style(h);
            unsafe { SetWindowLongW(h, GWL_STYLE, if ro { s | ES_READONLY } else { s & !ES_READONLY }) };
            st(h).map_or(0, |t| t.options as usize)
        }
        EM_GETOPTIONS => (t.options | if readonly(h) { ECO_READONLY } else { 0 }) as usize,
        EM_LIMITTEXT | EM_EXLIMITTEXT => {
            let v = if m == EM_LIMITTEXT { w } else { l } as u32;
            t.limit = if v == 0 { 65536 } else { v as usize };
            0
        }
        EM_GETLIMITTEXT => t.limit as usize,
        EM_GETRECT => {
            let r = format_rect(h, t);
            if l != 0 {
                unsafe { (l as *mut Rect).write_unaligned(r) };
            }
            0
        }
        EM_SETRECT | EM_SETRECTNP => {
            t.rect = (l != 0).then(|| unsafe { (l as *const Rect).read_unaligned() });
            relayout(h);
            invalidate(h);
            0
        }
        EM_SETMARGINS => {
            let l = l as u32;
            if w & 1 != 0 {
                t.margins.0 = if l & 0xffff == 0xffff { 2 } else { (l & 0xffff) as i32 };
            }
            if w & 2 != 0 {
                t.margins.1 = if l >> 16 == 0xffff { 2 } else { (l >> 16) as i32 };
            }
            relayout(h);
            invalidate(h);
            0
        }
        EM_GETMARGINS => ((t.margins.0 as u32 & 0xffff) | (t.margins.1 as u32) << 16) as usize,
        EM_POSFROMCHAR => {
            if w >= 0x10000 {
                // Rich edit: wParam a POINTL, lParam the character.
                let i = t.int(l as i32);
                let (x, y, _) = pos_xy(h, i);
                wr32(w, 0, x as u32);
                wr32(w, 4, y as u32);
                0
            } else {
                let i = t.int(w as i32);
                let (x, y, _) = pos_xy(h, i);
                ((x as u32 & 0xffff) | (y as u32) << 16) as usize
            }
        }
        EM_CHARFROMPOS => {
            let (x, y) = if l >= 0x10000 { (rd32(l, 0) as i32, rd32(l, 4) as i32) } else { (lo(l), hi(l)) };
            let i = hit(h, x, y);
            st(h).map_or(0, |t| t.ext(i) as usize)
        }
        EM_GETCHARFORMAT => get_char_format(h, w, l),
        EM_SETCHARFORMAT => set_char_format(h, w, l),
        EM_GETPARAFORMAT => get_para_format(h, l),
        EM_SETPARAFORMAT => set_para_format(h, l),
        EM_GETEVENTMASK => t.event_mask as usize,
        EM_SETEVENTMASK => core::mem::replace(&mut t.event_mask, l as u32) as usize,
        EM_SETBKGNDCOLOR => {
            let old = t.bk.unwrap_or_else(|| sys(COLOR_WINDOW));
            t.bk = if w != 0 { None } else { Some(l as u32 & 0xff_ffff) };
            invalidate(h);
            old as usize
        }
        EM_HIDESELECTION => {
            t.hide_sel = w != 0;
            if l != 0 {
                let s = style(h);
                unsafe { SetWindowLongW(h, GWL_STYLE, if w != 0 { s & !ES_NOHIDESEL } else { s | ES_NOHIDESEL }) };
            }
            invalidate(h);
            0
        }
        EM_GETSELTEXT => {
            let (a, b) = t.sel();
            let s = t.text(a, b, t.v1);
            put_str(l, s.len() + 1, &s, wide, true)
        }
        EM_GETTEXTRANGE => {
            if l == 0 {
                return 0;
            }
            let (s, e) = (rd32(l, 0) as i32, rd32(l, 4) as i32);
            let a = t.int(s.max(0));
            let b = if e < 0 { t.len() } else { t.int(e) };
            let txt = t.text(a, b.max(a), t.v1);
            put_str(rdp(l, 8), txt.len() + 1, &txt, wide, true)
        }
        EM_GETTEXTEX => {
            if w == 0 || l == 0 {
                return 0;
            }
            let cb = rd32(w, 0) as usize;
            let flags = rd32(w, 4);
            let cp = rd32(w, 8);
            let (a, b) = if flags & 2 != 0 { t.sel() } else { (0, t.len()) };
            let s = t.text(a, b, flags & 1 != 0);
            let uni = cp == 1200;
            let max = if uni { cb / 2 } else { cb };
            put_str(l, max, &s, uni, true)
        }
        EM_GETTEXTLENGTHEX => {
            let flags = if w != 0 { rd32(w, 0) } else { 0 };
            let cp = if w != 0 { rd32(w, 4) } else { 1200 };
            let n = t.text(0, t.len(), flags & 1 != 0).len();
            if flags & 16 != 0 && cp == 1200 { 2 * n } else { n }
        }
        EM_SETTEXTEX => {
            let flags = if w != 0 { rd32(w, 0) } else { 0 };
            let cp = if w != 0 { rd32(w, 4) } else { 0 };
            let uni = cp == 1200;
            let s = read_str(l, uni);
            let bytes: Vec<u8> = if uni { s.iter().map(|&c| wide_to_ansi(c)).collect() } else { (0..).map(|i| rd8(l, i)).take_while(|&c| c != 0).collect() };
            let multiline = style(h) & ES_MULTILINE != 0;
            if flags & 2 != 0 {
                let (a, b) = t.sel();
                let d = if rtf::is_rtf(&bytes) { rtf::read(&bytes, &t.doc.cfs[t.insert_cf(a, b) as usize].clone()) } else { plain_doc(t, &s, multiline) };
                replace_doc(h, a, b, &d);
            } else {
                let d = if rtf::is_rtf(&bytes) { rtf::read(&bytes, &t.doc.cfs[t.default_cf as usize].clone()) } else { plain_doc(t, &s, multiline) };
                set_all(h, d, flags & 1 != 0);
            }
            1
        }
        EM_FINDTEXT | EM_FINDTEXTEX => find_text(h, w as u32, l, false, m == EM_FINDTEXTEX),
        EM_FINDTEXTW | EM_FINDTEXTEXW => find_text(h, w as u32, l, true, m == EM_FINDTEXTEXW),
        EM_FINDWORDBREAK => {
            let i = t.int(l as i32);
            let r = match w {
                0 | 4 | 6 => word_left(t, i),
                1 | 5 | 7 => word_right(t, i),
                2 => return (i < t.len() && class(t.doc.text[i]) != 1) as usize,
                3 => return if i < t.len() && class(t.doc.text[i]) == 0 { 1 } else { 0 },
                _ => i,
            };
            t.ext(r) as usize
        }
        EM_STREAMIN => stream_in(h, w as u32, l),
        EM_STREAMOUT => stream_out(h, w as u32, l),
        EM_FORMATRANGE => format_range(h, w as u32, l),
        EM_DISPLAYBAND => 0,
        EM_SETTARGETDEVICE => {
            t.target = match l {
                0 => None,
                1 => Some(-1),
                v => Some(v as i32),
            };
            relayout(h);
            invalidate(h);
            1
        }
        EM_REQUESTRESIZE => {
            let c = client(h);
            let ht = content_height(t) + 2;
            let mut e = [0u8; 16];
            for (k, v) in [c.l, c.t, c.r, c.t + ht].iter().enumerate() {
                e[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
            }
            notify(h, EN_REQUESTRESIZE, &e);
            0
        }
        EM_SELECTIONTYPE => {
            let (a, b) = t.sel();
            if a == b {
                0
            } else if b - a > 1 {
                1 | 4
            } else {
                1
            }
        }
        EM_CANPASTE => (unsafe { IsClipboardFormatAvailable(1) } != 0 || unsafe { IsClipboardFormatAvailable(13) } != 0) as usize,
        EM_GETOLEINTERFACE => {
            // (RichEdit 1.0 has no Text Object Model.)
            let p = if l == 0 || t.v1 { 0 } else { tom::interface(h) };
            if l != 0 {
                wrp(l, 0, p);
            }
            (p != 0) as usize
        }
        EM_SETOLECALLBACK => 0,
        EM_GETSCROLLPOS => {
            if l != 0 {
                wr32(l, 0, t.xscroll as u32);
                wr32(l, 4, t.yscroll as u32);
            }
            1
        }
        EM_SETSCROLLPOS => {
            if l != 0 {
                set_scroll(h, rd32(l, 4) as i32, rd32(l, 0) as i32);
            }
            1
        }
        EM_SHOWSCROLLBAR => {
            unsafe { ShowScrollBar(h, w as i32, l as i32) };
            0
        }
        EM_GETTEXTMODE => (if t.plain_mode { 1 } else { 2 }) | 8 | 32,
        EM_SETTEXTMODE => {
            if t.len() != 0 {
                return 0x8007_0057;
            }
            if l & 1 != 0 {
                t.plain_mode = true;
            } else if l & 2 != 0 {
                t.plain_mode = false;
            }
            0
        }
        EM_AUTOURLDETECT => 0,
        EM_GETZOOM => {
            if w != 0 {
                wr32(w, 0, 0);
            }
            if l != 0 {
                wr32(l, 0, 0);
            }
            1
        }
        EM_GETHANDLE => 0,
        // The rest of WM_USER's range: answered 0, as unknown messages.
        0x400..=0x4ff => 0,
        _ => def(h, m, w, l, wide),
    }
}
