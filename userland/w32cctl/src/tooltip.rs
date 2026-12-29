//! Tooltips (tooltips_class32, TOOLTIPS_CLASS): a small pop-up window
//! that shows a "tool's" text when the pointer rests on it. A tool is a
//! window (TTF_IDISHWND) or a rectangle of one; its text is given, a
//! string resource, or asked for when it shows (LPSTR_TEXTCALLBACK:
//! TTN_GETDISPINFO to the tool's window).
//!
//! The control sees the mouse through TTM_RELAYEVENT, or by subclassing
//! the tool's window (TTF_SUBCLASS). A pointer that rests on a tool for
//! the initial delay shows its tip below the pointer (or centred below
//! the tool, TTF_CENTERTIP); moving to another tool shows that one after
//! the shorter reshow delay; a click, leaving the tool or the autopop
//! delay hide it (and after autopop it stays hidden until the pointer
//! leaves the tool). TTF_TRACK tips show where TTM_TRACKPOSITION says,
//! while TTM_TRACKACTIVATE has them on. TTN_SHOW and TTN_POP tell the
//! tool's window.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const TTM_ACTIVATE: u32 = 0x401;
const TTM_SETDELAYTIME: u32 = 0x403;
const TTM_ADDTOOLA: u32 = 0x404;
const TTM_DELTOOLA: u32 = 0x405;
const TTM_NEWTOOLRECTA: u32 = 0x406;
const TTM_RELAYEVENT: u32 = 0x407;
const TTM_GETTOOLINFOA: u32 = 0x408;
const TTM_SETTOOLINFOA: u32 = 0x409;
const TTM_HITTESTA: u32 = 0x40a;
const TTM_GETTEXTA: u32 = 0x40b;
const TTM_UPDATETIPTEXTA: u32 = 0x40c;
const TTM_GETTOOLCOUNT: u32 = 0x40d;
const TTM_ENUMTOOLSA: u32 = 0x40e;
const TTM_GETCURRENTTOOLA: u32 = 0x40f;
const TTM_WINDOWFROMPOINT: u32 = 0x410;
const TTM_TRACKACTIVATE: u32 = 0x411;
const TTM_TRACKPOSITION: u32 = 0x412;
const TTM_SETTIPBKCOLOR: u32 = 0x413;
const TTM_SETTIPTEXTCOLOR: u32 = 0x414;
const TTM_GETDELAYTIME: u32 = 0x415;
const TTM_GETTIPBKCOLOR: u32 = 0x416;
const TTM_GETTIPTEXTCOLOR: u32 = 0x417;
const TTM_SETMAXTIPWIDTH: u32 = 0x418;
const TTM_GETMAXTIPWIDTH: u32 = 0x419;
const TTM_SETMARGIN: u32 = 0x41a;
const TTM_GETMARGIN: u32 = 0x41b;
const TTM_POP: u32 = 0x41c;
const TTM_UPDATE: u32 = 0x41d;
const TTM_GETBUBBLESIZE: u32 = 0x41e;
const TTM_ADJUSTRECT: u32 = 0x41f;
const TTM_SETTITLEA: u32 = 0x420;
const TTM_SETTITLEW: u32 = 0x421;
const TTM_POPUP: u32 = 0x422;
const TTM_ADDTOOLW: u32 = 0x432;
const TTM_DELTOOLW: u32 = 0x433;
const TTM_NEWTOOLRECTW: u32 = 0x434;
const TTM_GETTOOLINFOW: u32 = 0x435;
const TTM_SETTOOLINFOW: u32 = 0x436;
const TTM_HITTESTW: u32 = 0x437;
const TTM_GETTEXTW: u32 = 0x438;
const TTM_UPDATETIPTEXTW: u32 = 0x439;
const TTM_ENUMTOOLSW: u32 = 0x43a;
const TTM_GETCURRENTTOOLW: u32 = 0x43b;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const TTF_IDISHWND: u32 = 0x1;
const TTF_CENTERTIP: u32 = 0x2;
const TTF_SUBCLASS: u32 = 0x10;
const TTF_TRACK: u32 = 0x20;
const TTF_ABSOLUTE: u32 = 0x80;
const TTF_DI_SETITEM: u32 = 0x8000;

const TTS_NOPREFIX: u32 = 0x2;

const TTN_GETDISPINFOA: i32 = -520;
const TTN_GETDISPINFOW: i32 = -530;
const TTN_SHOW: i32 = -521;
const TTN_POP: i32 = -522;

const TTDT_AUTOMATIC: u32 = 0;
const TTDT_RESHOW: u32 = 1;
const TTDT_AUTOPOP: u32 = 2;
const TTDT_INITIAL: u32 = 3;

const LPSTR_TEXTCALLBACK: usize = usize::MAX;
const CLR_DEFAULT: u32 = 0xff00_0000;
const COLOR_INFOTEXT: i32 = 23;
const COLOR_INFOBK: i32 = 24;
const WM_NCHITTEST: u32 = 0x84;
const WM_NOTIFYFORMAT_QUERY: u32 = 3;
const GWL_WNDPROC: i32 = -4;

const TIMER_SHOW: u32 = 1;
const TIMER_POP: u32 = 2;
const TIMER_LEAVE: u32 = 3;

/// The space between the border and the text.
const PAD_X: i32 = 3;
const PAD_Y: i32 = 2;
/// The text of a TTM_GETTEXT or TTM_GETTOOLINFO goes to a buffer of
/// this many characters (Windows assumes 80).
const TEXT_MAX: usize = 80;

#[derive(Clone)]
enum Text {
    Str(Vec<u16>),
    Callback,
    /// A string resource of `hinst`.
    Res(usize),
}

#[derive(Clone)]
struct Tool {
    flags: u32,
    hwnd: u32,
    id: usize,
    rect: Rect,
    hinst: usize,
    text: Text,
    lparam: usize,
    /// Its window takes W notifications (WM_NOTIFYFORMAT).
    wide: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    /// Waiting out the delay before showing tool `.0`.
    Pending(usize),
    Shown(usize),
    /// Shown, then hidden by the autopop delay: not again until the
    /// pointer leaves the tool.
    Expired(usize),
}

struct Tip {
    tools: Vec<Tool>,
    active: bool,
    state: State,
    /// The tool TTM_TRACKACTIVATE has on.
    tracking: Option<usize>,
    track_pos: (i32, i32),
    /// Initial, reshow and autopop delays (ms).
    delays: [u32; 3],
    max_width: i32,
    margin: Rect,
    bk: u32,
    fg: u32,
    font: u32,
    title: Vec<u16>,
    /// What is shown.
    text: Vec<u16>,
    unicode: bool,
}

fn st(h: u32) -> Option<&'static mut Tip> {
    state::<Tip>(h)
}

fn default_delays() -> [u32; 3] {
    [500, 100, 5000]
}

// ---- TOOLINFO ----

/// Its size with lParam.
pub const TOOLINFO: usize = at(44, 64);

/// Read a TOOLINFO (A or W): cbSize, uFlags, hwnd, uId, rect, hinst,
/// lpszText, lParam (TTTOOLINFO_V2 and later).
fn read_tool(p: usize, wide: bool) -> Tool {
    let size = rd32(p, 0);
    let flags = rd32(p, 4);
    let hinst = rdw(p, at(32, 40));
    let tp = rdw(p, at(36, 48));
    let text = if tp == LPSTR_TEXTCALLBACK {
        Text::Callback
    } else if tp != 0 && tp < 0x10000 {
        Text::Res(tp)
    } else {
        Text::Str(text_arg(tp, wide).unwrap_or_default())
    };
    Tool {
        flags,
        hwnd: rd32(p, 8),
        id: rdw(p, at(12, 16)),
        rect: Rect::read(p + at(16, 24)).unwrap_or_default(),
        hinst,
        text,
        lparam: if size as usize >= TOOLINFO { rdw(p, at(40, 56)) } else { 0 },
        wide: false,
    }
}

/// Write a tool into a TOOLINFO: its text copied into the buffer
/// lpszText points to (a callback's or a resource's as the value).
fn write_tool(p: usize, t: &Tool, wide: bool) {
    let size = rd32(p, 0);
    wr32(p, 4, t.flags);
    wrw(p, 8, crate::handle(t.hwnd));
    wrw(p, at(12, 16), t.id);
    t.rect.write(p + at(16, 24));
    wrw(p, at(32, 40), t.hinst);
    match &t.text {
        Text::Callback => wrw(p, at(36, 48), LPSTR_TEXTCALLBACK),
        Text::Res(id) => wrw(p, at(36, 48), *id),
        Text::Str(s) => {
            let buf = rdw(p, at(36, 48));
            if buf != 0 && buf != LPSTR_TEXTCALLBACK && buf >= 0x10000 {
                put_text(s, buf, TEXT_MAX as i32, wide);
            }
        }
    }
    if size as usize >= TOOLINFO {
        wrw(p, at(40, 56), t.lparam);
    }
}

fn find(t: &Tip, hwnd: u32, id: usize) -> Option<usize> {
    t.tools.iter().position(|x| x.hwnd == hwnd && x.id == id)
}

/// The window a tool is: itself (TTF_IDISHWND) or the one it is in.
fn tool_window(x: &Tool) -> u32 {
    if x.flags & TTF_IDISHWND != 0 { x.id as u32 } else { x.hwnd }
}

/// The tool at a point of window `w` (its client coordinates): a
/// rectangle of it first, else `w` itself as a tool (as Windows looks).
fn hit_tool(t: &Tip, w: u32, x: i32, y: i32, track: bool) -> Option<usize> {
    let ok = |k: &Tool| track || k.flags & TTF_TRACK == 0;
    t.tools
        .iter()
        .position(|k| ok(k) && k.flags & TTF_IDISHWND == 0 && k.hwnd == w && k.rect.contains(x, y))
        .or_else(|| t.tools.iter().position(|k| ok(k) && k.flags & TTF_IDISHWND != 0 && k.id == w as usize))
}

fn tool_at(t: &Tip, w: u32, x: i32, y: i32) -> Option<usize> {
    hit_tool(t, w, x, y, false)
}

/// The tool under the pointer now.
fn tool_under_pointer(t: &Tip) -> Option<usize> {
    let mut p = [0i32; 2];
    unsafe { GetCursorPos(&mut p) };
    let w = WindowFromPoint(p[0], p[1]);
    if w == 0 {
        return None;
    }
    let mut c = p;
    unsafe { ScreenToClient(w, &mut c) };
    tool_at(t, w, c[0], c[1])
}

// ---- Text ----

/// A notification's NMHDR about a tool, `extra` zeroed bytes after it.
fn tool_header(h: u32, x: &Tool, code: i32, extra: usize) -> Vec<u8> {
    let mut b = alloc::vec![0u8; NMHDR + extra];
    let p = b.as_mut_ptr() as usize;
    wrw(p, 0, crate::handle(h));
    wrw(p, W, x.id);
    wr32(p, 2 * W, code as u32);
    b
}

/// A notification to a tool's window (A or W code as it asked).
fn notify_tool(h: u32, x: &Tool, code_a: i32, code_w: i32, extra: &[u8]) -> (usize, Vec<u8>) {
    let code = if x.wide { code_w } else { code_a };
    let mut b = tool_header(h, x, code, extra.len());
    b[NMHDR..].copy_from_slice(extra);
    if x.hwnd == 0 {
        return (0, b);
    }
    let r = unsafe { SendMessageW(x.hwnd, WM_NOTIFY, x.id, b.as_mut_ptr() as usize) };
    (r, b)
}

fn load_string(hinst: usize, id: usize) -> Vec<u16> {
    let mut b = [0u16; 512];
    let n = unsafe { LoadStringW(hinst, id as u32, b.as_mut_ptr(), 512) }.max(0) as usize;
    b[..n].to_vec()
}

/// A tool's text, asking its window for a callback's (TTN_GETDISPINFO:
/// lpszText, szText[80], hinst, uFlags, lParam).
fn tool_text(h: u32, i: usize) -> Vec<u16> {
    let Some(t) = st(h) else { return Vec::new() };
    let Some(x) = t.tools.get(i).cloned() else { return Vec::new() };
    match &x.text {
        Text::Str(s) => s.clone(),
        Text::Res(id) => load_string(x.hinst, *id),
        Text::Callback => {
            let cw = if x.wide { 2 } else { 1 };
            // The offsets of szText, hinst, uFlags and lParam.
            const SZ: usize = NMHDR + W;
            let hi = SZ + 80 * cw;
            let (fl, lp) = (hi + W, hi + 2 * W);
            let code = if x.wide { TTN_GETDISPINFOW } else { TTN_GETDISPINFOA };
            let mut b = tool_header(h, &x, code, lp + W - NMHDR);
            let p = b.as_mut_ptr() as usize;
            let sz = p + SZ;
            wrw(p, NMHDR, sz);
            wr32(p, fl, x.flags);
            wrw(p, lp, x.lparam);
            if x.hwnd != 0 {
                unsafe { SendMessageW(x.hwnd, WM_NOTIFY, x.id, p) };
            }
            let (p, hinst, flags) = (rdw(p, NMHDR), rdw(p, hi), rd32(p, fl));
            let s = if p == sz {
                // In szText.
                let raw = &b[SZ..SZ + 80 * cw];
                if x.wide {
                    raw.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect()
                } else {
                    raw.iter().take_while(|&&c| c != 0).map(|&c| ansi_to_wide(c)).collect()
                }
            } else if p != 0 && p < 0x10000 && hinst != 0 {
                load_string(hinst, p)
            } else if p == LPSTR_TEXTCALLBACK {
                Vec::new()
            } else {
                text_arg(p, x.wide).unwrap_or_default()
            };
            if flags & TTF_DI_SETITEM != 0 {
                if let Some(t) = st(h) {
                    if let Some(k) = t.tools.get_mut(i) {
                        k.text = Text::Str(s.clone());
                    }
                }
            }
            s
        }
    }
}

/// Without TTS_NOPREFIX a single '&' goes, and "&&" shows one.
fn strip_prefix(h: u32, s: &[u16]) -> Vec<u16> {
    if style(h) & TTS_NOPREFIX != 0 {
        return s.to_vec();
    }
    let mut v = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'&' as u16 && i + 1 < s.len() {
            i += 1;
        }
        v.push(s[i]);
        i += 1;
    }
    v
}

fn draw_flags(t: &Tip) -> u32 {
    DT_NOPREFIX | if t.max_width > 0 { 0x10 } else { DT_SINGLELINE } // DT_WORDBREAK
}

/// The text's size (with the title's line, if any).
fn text_size_of(h: u32, t: &Tip, s: &[u16]) -> (i32, i32) {
    let d = FontDc::new(h, t.font);
    let mut r = Rect::new(0, 0, if t.max_width > 0 { t.max_width } else { 4096 }, 0);
    let fl = draw_flags(t) | DT_CALCRECT;
    let sv = if s.is_empty() { alloc::vec![b' ' as u16] } else { s.to_vec() };
    unsafe { DrawTextW(d.hdc, sv.as_ptr(), sv.len() as i32, &mut r, fl) };
    let (mut w, mut hh) = (r.w(), r.h());
    if !t.title.is_empty() {
        let (tw, th) = text_size(d.hdc, &t.title);
        w = w.max(tw);
        hh += th + 2;
    }
    (w, hh)
}

/// The window's size for a text of this size.
fn bubble(t: &Tip, (w, hh): (i32, i32)) -> (i32, i32) {
    (w + 2 * (1 + PAD_X) + t.margin.l + t.margin.r, hh + 2 * (1 + PAD_Y) + t.margin.t + t.margin.b)
}

// ---- Showing and hiding ----

fn show(h: u32, i: usize) {
    let text = tool_text(h, i);
    let Some(t) = st(h) else { return };
    let Some(x) = t.tools.get(i).cloned() else { return };
    t.text = strip_prefix(h, &text);
    if t.text.is_empty() && t.title.is_empty() {
        t.state = State::Idle;
        return;
    }
    let (w, hh) = bubble(t, text_size_of(h, t, &t.text));
    let (sw, sh) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
    let mut p = [0i32; 2];
    unsafe { GetCursorPos(&mut p) };
    let (mut px, mut py) = if x.flags & TTF_TRACK != 0 {
        if x.flags & TTF_ABSOLUTE != 0 { t.track_pos } else { (t.track_pos.0, t.track_pos.1) }
    } else if x.flags & TTF_CENTERTIP != 0 {
        let mut r = Rect::default();
        let tw = tool_window(&x);
        if x.flags & TTF_IDISHWND != 0 {
            unsafe { GetWindowRect(tw, &mut r) };
        } else {
            r = x.rect;
            unsafe { MapWindowPoints(tw, 0, &mut r, 2) };
        }
        ((r.l + r.r) / 2 - w / 2, r.b + 2)
    } else {
        // Below the pointer (its arrow is about 20 pels tall).
        (p[0], p[1] + 20)
    };
    if x.flags & TTF_ABSOLUTE == 0 {
        px = px.clamp(0, (sw - w).max(0));
        if py + hh > sh {
            py = if x.flags & TTF_TRACK != 0 { sh - hh } else { p[1] - hh - 2 };
        }
        py = py.max(0);
    }
    t.state = State::Shown(i);
    unsafe { SetWindowPos(h, 0xffff_ffff, px, py, w, hh, 0x10) }; // HWND_TOPMOST, SWP_NOACTIVATE
    let (r, _) = notify_tool(h, &x, TTN_SHOW, TTN_SHOW, &[]);
    let _ = r;
    unsafe {
        SetWindowPos(h, 0xffff_ffff, 0, 0, 0, 0, 0x53); // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW
        InvalidateRect(h, core::ptr::null(), 1);
        UpdateWindow(h);
    }
    if x.flags & TTF_TRACK == 0 {
        let pop = st(h).map_or(5000, |t| t.delays[2]);
        unsafe {
            SetTimer(h, TIMER_POP as usize, pop, 0);
            SetTimer(h, TIMER_LEAVE as usize, 100, 0);
        }
    }
}

/// Hide the tip (TTN_POP to its tool) and go to `next`.
fn hide(h: u32, next: State) {
    let Some(t) = st(h) else { return };
    let was = t.state;
    t.state = next;
    unsafe {
        KillTimer(h, TIMER_POP as usize);
        if !matches!(next, State::Pending(_) | State::Expired(_)) {
            KillTimer(h, TIMER_LEAVE as usize);
        }
        if !matches!(next, State::Pending(_)) {
            KillTimer(h, TIMER_SHOW as usize);
        }
    }
    if let State::Shown(i) = was {
        unsafe { ShowWindow(h, 0) };
        if let Some(x) = st(h).and_then(|t| t.tools.get(i).cloned()) {
            notify_tool(h, &x, TTN_POP, TTN_POP, &[]);
        }
    }
}

/// A mouse message on a tool's window (TTM_RELAYEVENT or the subclass).
fn relay(h: u32, w: u32, m: u32, l: usize) {
    let Some(t) = st(h) else { return };
    if !t.active || t.tracking.is_some() {
        return;
    }
    match m {
        WM_MOUSEMOVE => {
            let hit = tool_at(t, w, lo(l), hi(l));
            match (t.state, hit) {
                (_, None) => {
                    if t.state != State::Idle {
                        hide(h, State::Idle);
                    }
                }
                (State::Shown(i), Some(k)) if i == k => {}
                (State::Expired(i), Some(k)) if i == k => {}
                (State::Shown(_), Some(k)) => {
                    // Another tool: it shows after the reshow delay.
                    let d = t.delays[1];
                    hide(h, State::Pending(k));
                    unsafe { SetTimer(h, TIMER_SHOW as usize, d.max(1), 0) };
                }
                (_, Some(k)) => {
                    // Waiting: the pointer must rest for the delay.
                    let d = t.delays[0];
                    t.state = State::Pending(k);
                    unsafe {
                        SetTimer(h, TIMER_SHOW as usize, d.max(1), 0);
                        SetTimer(h, TIMER_LEAVE as usize, 100, 0);
                    }
                }
            }
        }
        0x201..=0x209 => {
            // A click hides it until the pointer comes to a tool again.
            if let Some(i) = tool_at(t, w, lo(l), hi(l)) {
                hide(h, State::Expired(i));
                unsafe { SetTimer(h, TIMER_LEAVE as usize, 100, 0) };
            } else {
                hide(h, State::Idle);
            }
        }
        _ => {}
    }
}

// ---- TTF_SUBCLASS: the tool's window relays its own mouse messages ----

const OLD_PROC: &str = "Rs2TipOld";
const CONTROL: &str = "Rs2TipCtl";

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlTipSubclassProc")]
    fn __w32t_Rs2CctlTipSubclassProc();
}

fn prop(w: u32, n: &str) -> usize {
    let z = wz(n);
    unsafe { GetPropW(w, z.as_ptr()) }
}

fn subclass(w: u32, h: u32) {
    if w == 0 || unsafe { IsWindow(w) } == 0 {
        return;
    }
    if prop(w, OLD_PROC) != 0 {
        unsafe { SetPropW(w, wz(CONTROL).as_ptr(), h as usize) };
        return;
    }
    let old = unsafe { SetWindowLongPtrW(w, GWL_WNDPROC, (__w32t_Rs2CctlTipSubclassProc as unsafe extern "C" fn()) as usize) };
    unsafe {
        SetPropW(w, wz(OLD_PROC).as_ptr(), old);
        SetPropW(w, wz(CONTROL).as_ptr(), h as usize);
    }
}

fn unsubclass(w: u32) {
    if w == 0 || unsafe { IsWindow(w) } == 0 {
        return;
    }
    let old = prop(w, OLD_PROC);
    if old == 0 {
        return;
    }
    unsafe {
        SetWindowLongPtrW(w, GWL_WNDPROC, old);
        RemovePropW(w, wz(OLD_PROC).as_ptr());
        RemovePropW(w, wz(CONTROL).as_ptr());
    }
}

/// Unsubclass `w` unless another tool of this control still needs it.
fn release_window(h: u32, w: u32) {
    let used = st(h).is_some_and(|t| t.tools.iter().any(|x| x.flags & TTF_SUBCLASS != 0 && tool_window(x) == w));
    if !used && prop(w, CONTROL) as u32 == h {
        unsubclass(w);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlTipSubclassProc(w: u32, m: u32, wp: usize, lp: usize) -> usize {
    let old = prop(w, OLD_PROC);
    let h = prop(w, CONTROL) as u32;
    if old == 0 {
        return unsafe { DefWindowProcW(w, m, wp, lp) };
    }
    if (WM_MOUSEMOVE..=0x209).contains(&m) && h != 0 && unsafe { IsWindow(h) } != 0 {
        relay(h, w, m, lp);
    }
    if m == WM_NCDESTROY {
        unsubclass(w);
    }
    unsafe { CallWindowProcW(old, w, m, wp, lp) }
}

// ---- Painting ----

fn on_paint(h: u32) {
    let Some(t) = st(h) else { return };
    let c = client(h);
    let bk = if t.bk == CLR_DEFAULT { sys(COLOR_INFOBK) } else { t.bk };
    let fg = if t.fg == CLR_DEFAULT { sys(COLOR_INFOTEXT) } else { t.fg };
    let fl = draw_flags(t);
    paint(h, t.font, |hdc| {
        fill_rgb(hdc, &c, bk);
        // A one-pel frame in the text colour.
        for r in [Rect::new(c.l, c.t, c.r, c.t + 1), Rect::new(c.l, c.b - 1, c.r, c.b), Rect::new(c.l, c.t, c.l + 1, c.b), Rect::new(c.r - 1, c.t, c.r, c.b)] {
            fill_rgb(hdc, &r, sys(6)); // COLOR_WINDOWFRAME
        }
        let mut r = Rect::new(c.l + 1 + PAD_X + t.margin.l, c.t + 1 + PAD_Y + t.margin.t, c.r - 1 - PAD_X - t.margin.r, c.b - 1 - PAD_Y - t.margin.b);
        if !t.title.is_empty() {
            let (_, th) = text_size(hdc, &t.title);
            draw_text(hdc, &t.title, &r, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX, fg);
            r.t += th + 2;
        }
        draw_text(hdc, &t.text, &r, fl, fg);
    });
}

// ---- The procedure ----

fn add(h: u32, p: usize, wide: bool) -> u32 {
    if p == 0 {
        return 0;
    }
    let mut x = read_tool(p, wide);
    let nf = unsafe { SendMessageW(x.hwnd, WM_NOTIFYFORMAT, h as usize, WM_NOTIFYFORMAT_QUERY as usize) };
    x.wide = nf == 2; // NFR_UNICODE
    let Some(t) = st(h) else { return 0 };
    if let Some(i) = find(t, x.hwnd, x.id) {
        t.tools[i] = x.clone();
    } else {
        t.tools.push(x.clone());
    }
    if x.flags & TTF_SUBCLASS != 0 {
        subclass(tool_window(&x), h);
    }
    1
}

fn delete(h: u32, p: usize) {
    if p == 0 {
        return;
    }
    let Some(t) = st(h) else { return };
    let Some(i) = find(t, rd32(p, 8), rdw(p, at(12, 16))) else { return };
    if matches!(t.state, State::Shown(k) | State::Pending(k) | State::Expired(k) if k == i) {
        hide(h, State::Idle);
    }
    let Some(t) = st(h) else { return };
    // Indices after it move down.
    t.state = match t.state {
        State::Shown(k) if k > i => State::Shown(k - 1),
        State::Pending(k) if k > i => State::Pending(k - 1),
        State::Expired(k) if k > i => State::Expired(k - 1),
        s => s,
    };
    if t.tracking == Some(i) {
        t.tracking = None;
    } else if let Some(k) = t.tracking.filter(|&k| k > i) {
        t.tracking = Some(k - 1);
    }
    let x = t.tools.remove(i);
    if x.flags & TTF_SUBCLASS != 0 {
        release_window(h, tool_window(&x));
    }
}

/// The tool a TOOLINFO names.
fn named(t: &Tip, p: usize) -> Option<usize> {
    if p == 0 { None } else { find(t, rd32(p, 8), rdw(p, at(12, 16))) }
}

/// The tool shown (or waiting), if any.
fn current(t: &Tip) -> Option<usize> {
    match t.state {
        State::Shown(i) => Some(i),
        _ => t.tracking,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlTooltipProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(
                h,
                Tip {
                    tools: Vec::new(),
                    active: true,
                    state: State::Idle,
                    tracking: None,
                    track_pos: (0, 0),
                    delays: default_delays(),
                    max_width: -1,
                    margin: Rect::default(),
                    bk: CLR_DEFAULT,
                    fg: CLR_DEFAULT,
                    font: 0,
                    title: Vec::new(),
                    text: Vec::new(),
                    unicode: true,
                },
            );
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            if let Some(t) = st(h) {
                let ws: Vec<u32> = t.tools.iter().filter(|x| x.flags & TTF_SUBCLASS != 0).map(tool_window).collect();
                t.tools.clear();
                for w in ws {
                    if prop(w, CONTROL) as u32 == h {
                        unsubclass(w);
                    }
                }
            }
            drop_state::<Tip>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    let wide_msg = matches!(m, TTM_ADDTOOLW..=TTM_GETCURRENTTOOLW | TTM_SETTITLEW);
    match m {
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SETFONT => {
            t.font = w as u32;
            0
        }
        WM_GETFONT => crate::handle(t.font),
        WM_NCHITTEST => 1, // HTCLIENT
        // The pointer on the tip itself, or a click on it: it goes.
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            if let State::Shown(i) = t.state {
                if t.tracking.is_none() {
                    hide(h, State::Expired(i));
                }
            }
            0
        }
        WM_TIMER => {
            match w as u32 {
                TIMER_SHOW => {
                    unsafe { KillTimer(h, crate::handle(TIMER_SHOW)) };
                    if let State::Pending(i) = t.state {
                        // Only if the pointer is still on it.
                        if tool_under_pointer(t) == Some(i) {
                            show(h, i);
                        } else {
                            hide(h, State::Idle);
                        }
                    }
                }
                TIMER_POP => {
                    if let State::Shown(i) = t.state {
                        hide(h, State::Expired(i));
                    }
                }
                TIMER_LEAVE => {
                    let under = tool_under_pointer(t);
                    match t.state {
                        State::Shown(i) | State::Pending(i) | State::Expired(i) if under != Some(i) => hide(h, State::Idle),
                        State::Idle => unsafe {
                            KillTimer(h, crate::handle(TIMER_LEAVE));
                        },
                        _ => {}
                    }
                }
                _ => {}
            }
            0
        }
        // Shown with a tip only, whoever asks (FrontPage creates its with
        // WS_VISIBLE): no SWP_SHOWWINDOW.
        WM_WINDOWPOSCHANGING => {
            if !matches!(t.state, State::Shown(_)) && l != 0 {
                unsafe { *((l + at(24, 32)) as *mut u32) &= !0x40 };
            }
            0
        }
        WM_WINDOWPOSCHANGED => unsafe { DefWindowProcW(h, m, w, l) },
        WM_NOTIFYFORMAT => 2, // NFR_UNICODE
        TTM_ACTIVATE => {
            t.active = w != 0;
            if !t.active {
                hide(h, State::Idle);
            }
            0
        }
        TTM_SETDELAYTIME => {
            let v = l as i32;
            match w as u32 {
                TTDT_AUTOMATIC => {
                    t.delays = if v < 0 { default_delays() } else { [v as u32, v as u32 / 5, v as u32 * 10] };
                }
                TTDT_RESHOW => t.delays[1] = if v < 0 { 100 } else { v as u32 },
                TTDT_AUTOPOP => t.delays[2] = if v < 0 { 5000 } else { v as u32 },
                TTDT_INITIAL => t.delays[0] = if v < 0 { 500 } else { v as u32 },
                _ => {}
            }
            0
        }
        TTM_GETDELAYTIME => match w as u32 {
            TTDT_RESHOW => crate::handle(t.delays[1]),
            TTDT_AUTOPOP => crate::handle(t.delays[2]),
            _ => crate::handle(t.delays[0]),
        },
        TTM_ADDTOOLA | TTM_ADDTOOLW => crate::handle(add(h, l, wide_msg)),
        TTM_DELTOOLA | TTM_DELTOOLW => {
            delete(h, l);
            0
        }
        TTM_NEWTOOLRECTA | TTM_NEWTOOLRECTW => {
            if let Some(i) = named(t, l) {
                t.tools[i].rect = Rect::read(l + at(16, 24)).unwrap_or_default();
            }
            0
        }
        TTM_RELAYEVENT => {
            if l != 0 {
                relay(h, rd32(l, 0), rd32(l, W), rdw(l, 3 * W));
            }
            0
        }
        TTM_GETTOOLINFOA | TTM_GETTOOLINFOW => match named(t, l) {
            Some(i) => {
                write_tool(l, &t.tools[i], wide_msg);
                1
            }
            None => 0,
        },
        TTM_SETTOOLINFOA | TTM_SETTOOLINFOW => {
            if let Some(i) = named(t, l) {
                let wide = t.tools[i].wide;
                let mut x = read_tool(l, wide_msg);
                x.wide = wide;
                let old = tool_window(&t.tools[i]);
                let sub = t.tools[i].flags & TTF_SUBCLASS != 0;
                t.tools[i] = x.clone();
                if sub && (x.flags & TTF_SUBCLASS == 0 || tool_window(&x) != old) {
                    release_window(h, old);
                }
                if x.flags & TTF_SUBCLASS != 0 {
                    subclass(tool_window(&x), h);
                }
            }
            0
        }
        TTM_HITTESTA | TTM_HITTESTW => {
            // TTHITTESTINFO: hwnd, pt, ti.
            if l == 0 {
                return 0;
            }
            let (hw, x, y) = (rd32(l, 0), rd32(l, W) as i32, rd32(l, W + 4) as i32);
            let hit = hit_tool(t, hw, x, y, true);
            match hit {
                Some(i) => {
                    if rd32(l, W + 8) == 0 {
                        wr32(l, W + 8, TOOLINFO as u32);
                    }
                    write_tool(l + W + 8, &t.tools[i], wide_msg);
                    1
                }
                None => 0,
            }
        }
        TTM_GETTEXTA | TTM_GETTEXTW => {
            if let Some(i) = named(t, l) {
                let s = tool_text(h, i);
                let buf = rdw(l, at(36, 48));
                let n = if w != 0 { w as i32 } else { TEXT_MAX as i32 };
                if buf != 0 && buf != LPSTR_TEXTCALLBACK {
                    put_text(&s, buf, n, wide_msg);
                }
            }
            0
        }
        TTM_UPDATETIPTEXTA | TTM_UPDATETIPTEXTW => {
            if let Some(i) = named(t, l) {
                let x = read_tool(l, wide_msg);
                t.tools[i].text = x.text;
                t.tools[i].hinst = x.hinst;
                if current(t) == Some(i) {
                    show(h, i);
                }
            }
            0
        }
        TTM_GETTOOLCOUNT => crate::handle(t.tools.len() as u32),
        TTM_ENUMTOOLSA | TTM_ENUMTOOLSW => match t.tools.get(w as usize) {
            Some(x) => {
                if l != 0 {
                    write_tool(l, x, wide_msg);
                }
                1
            }
            None => 0,
        },
        TTM_GETCURRENTTOOLA | TTM_GETCURRENTTOOLW => match current(t) {
            Some(i) => {
                if l != 0 {
                    write_tool(l, &t.tools[i], wide_msg);
                }
                1
            }
            None => 0,
        },
        TTM_WINDOWFROMPOINT => {
            if l == 0 {
                return 0;
            }
            crate::handle(WindowFromPoint(rd32(l, 0) as i32, rd32(l, 4) as i32))
        }
        TTM_TRACKACTIVATE => {
            if w != 0 {
                if let Some(i) = named(t, l) {
                    t.tracking = Some(i);
                    show(h, i);
                }
            } else {
                t.tracking = None;
                hide(h, State::Idle);
            }
            0
        }
        TTM_TRACKPOSITION => {
            t.track_pos = (lo(l), hi(l));
            if let Some(i) = t.tracking {
                show(h, i);
            }
            0
        }
        TTM_SETTIPBKCOLOR => {
            t.bk = w as u32;
            invalidate(h);
            0
        }
        TTM_SETTIPTEXTCOLOR => {
            t.fg = w as u32;
            invalidate(h);
            0
        }
        TTM_GETTIPBKCOLOR => {
            if t.bk == CLR_DEFAULT {
                crate::handle(sys(COLOR_INFOBK))
            } else {
                crate::handle(t.bk)
            }
        }
        TTM_GETTIPTEXTCOLOR => {
            if t.fg == CLR_DEFAULT {
                crate::handle(sys(COLOR_INFOTEXT))
            } else {
                crate::handle(t.fg)
            }
        }
        TTM_SETMAXTIPWIDTH => crate::handle(core::mem::replace(&mut t.max_width, l as i32) as u32),
        TTM_GETMAXTIPWIDTH => crate::handle(t.max_width as u32),
        TTM_SETMARGIN => {
            if let Some(r) = Rect::read(l) {
                t.margin = r;
            }
            0
        }
        TTM_GETMARGIN => {
            t.margin.write(l);
            0
        }
        TTM_POP => {
            hide(h, State::Idle);
            0
        }
        TTM_POPUP => {
            if let Some(i) = tool_under_pointer(t) {
                hide(h, State::Idle);
                show(h, i);
            }
            0
        }
        TTM_UPDATE => {
            if let Some(i) = current(t) {
                show(h, i);
            }
            0
        }
        TTM_GETBUBBLESIZE => {
            let Some(i) = named(t, l) else { return 0 };
            let s = strip_prefix(h, &tool_text(h, i));
            let Some(t) = st(h) else { return 0 };
            let (bw, bh) = bubble(t, text_size_of(h, t, &s));
            crate::handle((bw as u32 & 0xffff) | (bh as u32) << 16)
        }
        TTM_ADJUSTRECT => {
            // TRUE: a text rectangle to the window's; FALSE: back.
            let Some(mut r) = Rect::read(l) else { return 0 };
            let (dl, dt, dr, db) = (1 + PAD_X + t.margin.l, 1 + PAD_Y + t.margin.t, 1 + PAD_X + t.margin.r, 1 + PAD_Y + t.margin.b);
            if w != 0 {
                r = Rect::new(r.l - dl, r.t - dt, r.r + dr, r.b + db);
            } else {
                r = Rect::new(r.l + dl, r.t + dt, r.r - dr, r.b - db);
            }
            r.write(l);
            1
        }
        TTM_SETTITLEA | TTM_SETTITLEW => {
            t.title = text_arg(l, m == TTM_SETTITLEW).unwrap_or_default();
            1
        }
        CCM_SETUNICODEFORMAT => crate::handle(core::mem::replace(&mut t.unicode, w != 0) as u32),
        CCM_GETUNICODEFORMAT => crate::handle(t.unicode as u32),
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
