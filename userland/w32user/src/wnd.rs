//! USER's window manager: classes, windows, messages, painting.
//!
//! WIN16's (userland/win16/src/user.rs) in 32-bit form. A top-level
//! window with a caption or a frame is a PM frame window (title bar,
//! system menu, sizing border and buttons from the window style, the
//! menu bar) with a client window of the class `Win32Wnd`. Other windows
//! (child windows, and pop-ups without a caption) are `Win32Wnd` windows
//! in their parent's client (or on the desktop); one with a border or
//! scroll bars is a `Win32Frame` window that draws the border and holds
//! the client and the scroll bars (Windows' non-client area). The HWND is
//! a handle of this table; messages for it arrive on the PM client.
//!
//! Messages PM sends to the client come to `pm_wndproc`, which
//! translates them (Windows' y grows down from the client's top-left
//! corner) and calls the window procedure. Messages PM posts (input,
//! WM_PAINT, WM_TIMER) come out of GetMessage translated the same way
//! and go to the procedure through DispatchMessage. While a translated
//! message is being handled, DefWindowProc for it passes the PM message
//! on to WinDefWindowProc; other messages get Windows' default here.
//!
//! Messages are handled in their A form (text in the process code page):
//! a window whose procedure is a W one (its class registered with
//! RegisterClassW, or subclassed with SetWindowLongW) gets the W form,
//! converted on the way (`deliver`). A window belongs to the thread that
//! made it; SendMessage to another thread's window goes through PM's
//! WinSendMsg, which waits for that thread to take it.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::any::Any;

use crate::gdi;
use crate::pm::*;
use crate::res::Name;
use crate::{call4, far_str, queue, read_rect, tid, trace, write_rect, z, Global};

// Windows messages.
pub const W_NULL: u16 = 0x0000;
pub const W_CREATE: u16 = 0x0001;
pub const W_DESTROY: u16 = 0x0002;
pub const W_MOVE: u16 = 0x0003;
pub const W_SIZE: u16 = 0x0005;
pub const W_ACTIVATE: u16 = 0x0006;
pub const W_SETFOCUS: u16 = 0x0007;
pub const W_KILLFOCUS: u16 = 0x0008;
pub const W_ENABLE: u16 = 0x000a;
pub const W_SETREDRAW: u16 = 0x000b;
pub const W_SETTEXT: u16 = 0x000c;
pub const W_GETTEXT: u16 = 0x000d;
pub const W_GETTEXTLENGTH: u16 = 0x000e;
pub const W_PAINT: u16 = 0x000f;
pub const W_CLOSE: u16 = 0x0010;
pub const W_QUERYENDSESSION: u16 = 0x0011;
pub const W_QUIT: u16 = 0x0012;
pub const W_ERASEBKGND: u16 = 0x0014;
pub const W_SYSCOLORCHANGE: u16 = 0x0015;
pub const W_SHOWWINDOW: u16 = 0x0018;
pub const W_SETTINGCHANGE: u16 = 0x001a;
pub const W_ACTIVATEAPP: u16 = 0x001c;
pub const W_CHILDACTIVATE: u16 = 0x0022;
pub const W_SETCURSOR: u16 = 0x0020;
pub const W_MOUSEACTIVATE: u16 = 0x0021;
pub const W_GETMINMAXINFO: u16 = 0x0024;
pub const W_NEXTDLGCTL: u16 = 0x0028;
pub const W_DRAWITEM: u16 = 0x002b;
pub const W_MEASUREITEM: u16 = 0x002c;
pub const W_DELETEITEM: u16 = 0x002d;
pub const W_VKEYTOITEM: u16 = 0x002e;
pub const W_CHARTOITEM: u16 = 0x002f;
pub const W_SETFONT: u16 = 0x0030;
pub const W_GETFONT: u16 = 0x0031;
pub const W_COMPAREITEM: u16 = 0x0039;
pub const W_WINDOWPOSCHANGING: u16 = 0x0046;
pub const W_WINDOWPOSCHANGED: u16 = 0x0047;
pub const W_NOTIFY: u16 = 0x004e;
pub const W_HELP: u16 = 0x0053;
pub const W_NOTIFYFORMAT: u16 = 0x0055;
pub const W_CONTEXTMENU: u16 = 0x007b;
pub const W_STYLECHANGING: u16 = 0x007c;
pub const W_STYLECHANGED: u16 = 0x007d;
pub const W_GETICON: u16 = 0x007f;
pub const W_SETICON: u16 = 0x0080;
pub const W_NCCREATE: u16 = 0x0081;
pub const W_NCDESTROY: u16 = 0x0082;
pub const W_NCCALCSIZE: u16 = 0x0083;
pub const W_NCHITTEST: u16 = 0x0084;
pub const W_NCPAINT: u16 = 0x0085;
pub const W_NCACTIVATE: u16 = 0x0086;
const W_NCMOUSEMOVE: u16 = 0x00a0;
const W_NCLBUTTONDOWN: u16 = 0x00a1;
const W_NCLBUTTONDBLCLK: u16 = 0x00a3;
const W_NCMBUTTONDBLCLK: u16 = 0x00a9;
const W_SIZING: u16 = 0x0214;
const W_MOVING: u16 = 0x0216;
const W_ENTERSIZEMOVE: u16 = 0x0231;
const W_EXITSIZEMOVE: u16 = 0x0232;
/// WM_NCHITTEST's answers.
const HTCLIENT: usize = 1;
const HTCAPTION: usize = 2;
pub const W_GETDLGCODE: u16 = 0x0087;
pub const W_KEYDOWN: u16 = 0x0100;
pub const W_KEYUP: u16 = 0x0101;
pub const W_CHAR: u16 = 0x0102;
pub const W_DEADCHAR: u16 = 0x0103;
pub const W_SYSKEYDOWN: u16 = 0x0104;
pub const W_SYSKEYUP: u16 = 0x0105;
pub const W_SYSCHAR: u16 = 0x0106;
pub const W_INITDIALOG: u16 = 0x0110;
pub const W_COMMAND: u16 = 0x0111;
pub const W_SYSCOMMAND: u16 = 0x0112;
pub const W_TIMER: u16 = 0x0113;
pub const W_HSCROLL: u16 = 0x0114;
pub const W_VSCROLL: u16 = 0x0115;
pub const W_INITMENU: u16 = 0x0116;
pub const W_INITMENUPOPUP: u16 = 0x0117;
pub const W_MENUSELECT: u16 = 0x011f;
pub const W_MENUCHAR: u16 = 0x0120;
pub const W_ENTERIDLE: u16 = 0x0121;
pub const W_CTLCOLORMSGBOX: u16 = 0x0132;
pub const W_CTLCOLOREDIT: u16 = 0x0133;
pub const W_CTLCOLORLISTBOX: u16 = 0x0134;
pub const W_CTLCOLORBTN: u16 = 0x0135;
pub const W_CTLCOLORDLG: u16 = 0x0136;
pub const W_CTLCOLORSCROLLBAR: u16 = 0x0137;
pub const W_CTLCOLORSTATIC: u16 = 0x0138;
pub const W_MOUSEMOVE: u16 = 0x0200;
pub const W_LBUTTONDOWN: u16 = 0x0201;
pub const W_LBUTTONUP: u16 = 0x0202;
pub const W_LBUTTONDBLCLK: u16 = 0x0203;
pub const W_RBUTTONDOWN: u16 = 0x0204;
pub const W_RBUTTONUP: u16 = 0x0205;
pub const W_MBUTTONDOWN: u16 = 0x0207;
pub const W_MOUSEWHEEL: u16 = 0x020a;
pub const W_MOUSEHWHEEL: u16 = 0x020e;
/// PMWIN's wheel messages (pmwin input.rs): mp1 the pointer in desktop
/// coordinates, mp2 the amount (120 a notch) | KC_ flags << 16.
const WM_RS2_WHEEL: u32 = 0x0ff9;
const WM_RS2_HWHEEL: u32 = 0x0ffa;

/// Lines a wheel message of `wp` scrolls (SPI_GETWHEELSCROLLLINES, 3, a
/// notch) and whether up (towards the start); for the controls.
pub fn wheel_lines(wp: usize) -> (i32, bool) {
    let amount = (wp >> 16) as i16 as i32;
    ((amount.abs() * 3 / 120).max(1), amount > 0)
}
pub const W_PARENTNOTIFY: u16 = 0x0210;
pub const W_ENTERMENULOOP: u16 = 0x0211;
pub const W_EXITMENULOOP: u16 = 0x0212;
pub const W_CAPTURECHANGED: u16 = 0x0215;
pub const W_MDICREATE: u16 = 0x0220;
pub const W_CUT: u16 = 0x0300;
pub const W_COPY: u16 = 0x0301;
pub const W_PASTE: u16 = 0x0302;
pub const W_CLEAR: u16 = 0x0303;
pub const W_UNDO: u16 = 0x0304;
pub const W_QUERYNEWPALETTE: u16 = 0x030f;
pub const W_PALETTECHANGED: u16 = 0x0311;
pub const W_PRINTCLIENT: u16 = 0x0318;
pub const W_USER: u16 = 0x0400;

// Window styles.
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_MINIMIZE: u32 = 0x2000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_DISABLED: u32 = 0x0800_0000;
pub const W_CLIPSIBLINGS: u32 = 0x0400_0000;
pub const WS_CLIPCHILDREN: u32 = 0x0200_0000;
pub const WS_MAXIMIZE: u32 = 0x0100_0000;
pub const WS_CAPTION: u32 = 0x00c0_0000;
pub const WS_BORDER: u32 = 0x0080_0000;
pub const WS_DLGFRAME: u32 = 0x0040_0000;
pub const WS_VSCROLL: u32 = 0x0020_0000;
pub const WS_HSCROLL: u32 = 0x0010_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_GROUP: u32 = 0x0002_0000;
pub const WS_TABSTOP: u32 = 0x0001_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
pub const WS_EX_DLGMODALFRAME: u32 = 0x0000_0001;
pub const WS_EX_NOPARENTNOTIFY: u32 = 0x0000_0004;
pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
pub const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
pub const WS_EX_APPWINDOW: u32 = 0x0004_0000;

pub const CS_VREDRAW: u32 = 0x0001;
pub const CS_HREDRAW: u32 = 0x0002;
pub const CS_DBLCLKS: u32 = 0x0008;
pub const CS_OWNDC: u32 = 0x0020;
pub const CS_CLASSDC: u32 = 0x0040;
pub const CS_PARENTDC: u32 = 0x0080;
pub const CS_GLOBALCLASS: u32 = 0x4000;

pub const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;

/// PM message numbers of Windows messages: posted with PostMessage, and
/// sent from another thread (A or W form).
pub const POSTED: u32 = 0x0001_0000;
pub const XSEND_A: u32 = 0x0002_0000;
pub const XSEND_W: u32 = 0x0003_0000;

pub struct Class {
    /// Upper case.
    pub name: Vec<u8>,
    pub atom: u16,
    pub style: u32,
    pub proc_: usize,
    /// The procedure takes the W forms of messages (RegisterClassW).
    pub unicode: bool,
    pub cls_extra: Vec<u8>,
    pub wnd_extra: u32,
    /// The module (0: the system's classes).
    pub hinst: usize,
    pub icon: u32,
    pub icon_sm: u32,
    pub cursor: u32,
    pub brush: u32,
    pub menu: Option<Name>,
}

pub struct Wnd {
    pub hwnd: u16,
    /// The PM frame (top-level windows), the `Win32Frame` (windows with
    /// a border or scroll bars) or the window itself.
    pub frame: u32,
    /// The PM window of the client area.
    pub client: u32,
    pub class: usize,
    pub proc_: usize,
    pub unicode: bool,
    pub style: u32,
    pub exstyle: u32,
    /// The parent (child windows) or the owner (top-level windows).
    pub parent: u16,
    pub id: usize,
    pub hinst: usize,
    pub user_data: usize,
    pub extra: Vec<u8>,
    /// The window text (windows without a title bar).
    pub text: Vec<u8>,
    /// The menu bar (HMENU) of a top-level window.
    pub menu: u32,
    /// A PM frame window (with a title bar or a frame).
    pub framed: bool,
    /// The non-client parts of a plain window: WS_BORDER, WS_DLGFRAME,
    /// WS_THICKFRAME, WS_VSCROLL, WS_HSCROLL.
    pub nc: u32,
    /// The state of a built-in control.
    pub data: Option<Box<dyn Any>>,
    pub vsb: Option<crate::scroll::Bar>,
    pub hsb: Option<crate::scroll::Bar>,
    /// SetProp's properties: (name, data); an atom's name is "#atom".
    pub props: Vec<(Vec<u8>, usize)>,
    /// WM_NCCREATE has been sent: PM's messages reach the procedure from
    /// then on.
    pub created: bool,
    /// An overlapped window's first ShowWindow sends WM_SIZE and WM_MOVE.
    pub need_size: bool,
    /// The client origin WM_MOVE last told the program.
    pub moved_to: Option<u32>,
    /// RedrawWindow asked for a WM_PAINT with nothing invalid
    /// (RDW_INTERNALPAINT): GetMessage makes it when nothing else waits.
    pub internal_paint: bool,
    /// The thread that made it.
    pub tid: u32,
    /// The icons of WM_SETICON (big, small).
    pub icons: (usize, usize),
    /// DestroyWindow is under way: it sends WM_DESTROY itself.
    pub destroying: bool,
    /// SetWindowRgn's region (window coordinates), for GetWindowRgn.
    pub rgn: Option<crate::region::Rects>,
    /// What the program's WM_NCCALCSIZE takes off the client area beyond
    /// the standard non-client parts (left, top, right, bottom): VCL's
    /// BorderWidth, bevels and tool window edges. The window then has a
    /// `Win32Frame` that sends WM_NCPAINT.
    pub ncx: Option<[i32; 4]>,
    /// The first WM_NCCALCSIZE, between WM_NCCREATE and WM_CREATE: the
    /// program hears of no size yet.
    pub nc_create: bool,
    /// WM_NCCALCSIZE is being asked (a frame's formatting).
    pub nc_busy: bool,
}

/// A PM message being handled as a Windows message.
#[derive(Clone, Copy)]
struct InFlight {
    hwnd: u16,
    msg: u16,
    q: QMsg,
}

struct Timer {
    hwnd: u16,
    id: usize,
    pm_id: u32,
    proc_: usize,
    tid: u32,
}

struct User {
    classes: Vec<Class>,
    wnds: Vec<Box<Wnd>>,
    /// Destroyed windows, freed when no built-in procedure is running.
    gone: Vec<Box<Wnd>>,
    next_hwnd: u16,
    next_atom: u16,
    inflight: Vec<InFlight>,
    /// The PM message behind the last message GetMessage returned.
    last: Option<(u16, u16, QMsg)>,
    /// The characters of the WM_KEYDOWNs translated but not yet given to
    /// TranslateMessage: (PM time, hwnd, wParam, lParam, WM_CHAR or
    /// WM_SYSCHAR, the character).
    chars: Vec<(u32, u16, usize, usize, u16, u32)>,
    /// TranslateMessage's WM_CHARs (thread, message) not yet fetched.
    ready: Vec<(u32, QMsg)>,
    timers: Vec<Timer>,
    next_timer: u32,
    cascade: i32,
    msg_time: u32,
    msg_pos: u32,
    /// Procedures replaced by subclassing, and whether each takes W
    /// messages (CallWindowProc calls them in their form).
    procs: Vec<(usize, bool)>,
    /// Depth of built-in procedures running (freeing waits).
    native_depth: u32,
    pm_registered: bool,
    /// The window of a button press that said MA_NOACTIVATE (its
    /// DefWindowProc of the press then does not activate it).
    no_activate: Option<u16>,
    /// What TrackMouseEvent follows.
    tracks: Vec<Track>,
    /// The threads told that they are active (WM_ACTIVATEAPP).
    active_threads: Vec<u32>,
    /// The thread active before this process' one (WM_ACTIVATEAPP's
    /// lParam when it comes back).
    was_active: u32,
}

static USER: Global<User> = Global::new(User {
    classes: Vec::new(),
    wnds: Vec::new(),
    gone: Vec::new(),
    next_hwnd: 0x4004,
    next_atom: 0xc000,
    inflight: Vec::new(),
    last: None,
    no_activate: None,
    tracks: Vec::new(),
    active_threads: Vec::new(),
    was_active: 0,
    chars: Vec::new(),
    ready: Vec::new(),
    timers: Vec::new(),
    next_timer: 0x7000,
    cascade: 0,
    msg_time: 0,
    msg_pos: 0,
    procs: Vec::new(),
    native_depth: 0,
    pm_registered: false,
});

fn u() -> &'static mut User {
    USER.get()
}

/// A window by handle (the low word: HWNDs are 32 bits to programs).
pub fn wnd(h: u16) -> Option<&'static mut Wnd> {
    if h == 0 {
        return None;
    }
    u().wnds.iter_mut().find(|w| w.hwnd == h).map(|w| &mut **w)
}

/// A window by a program's HWND.
/// How many windows there are (GetGuiResources).
pub fn window_count() -> usize {
    u().wnds.len()
}

/// The windows' handles, for enumerations.
pub fn all_windows() -> Vec<u16> {
    u().wnds.iter().map(|w| w.hwnd).collect()
}

pub fn hw(h: u32) -> u16 {
    if h > 0xffff { 0 } else { h as u16 }
}

/// The state of a built-in control.
pub fn data<T: 'static>(h: u16) -> Option<&'static mut T> {
    wnd(h)?.data.as_mut()?.downcast_mut::<T>()
}

fn by_client(pm: u32) -> Option<&'static mut Wnd> {
    u().wnds.iter_mut().find(|w| w.client == pm).map(|w| &mut **w)
}

fn by_frame(pm: u32) -> Option<&'static mut Wnd> {
    u().wnds.iter_mut().find(|w| w.frame == pm || w.client == pm).map(|w| &mut **w)
}

/// The Windows window of a PM window (0 if none).
pub fn hwnd_of(pm: u32) -> u16 {
    by_frame(pm).map_or(0, |w| w.hwnd)
}

/// The Windows window of a PM window or of the nearest PM ancestor that
/// is one (a scroll bar's window).
pub fn hwnd_above(pm: u32) -> u16 {
    let mut p = pm;
    for _ in 0..8 {
        if p == 0 || p == HWND_DESKTOP {
            return 0;
        }
        let h = hwnd_of(p);
        if h != 0 {
            return h;
        }
        p = unsafe { WinQueryWindow(p, QW_PARENT) };
    }
    0
}

/// The client area's update rectangle (Windows coordinates).
pub fn update_rect(h: u16) -> Option<[i32; 4]> {
    let c = wnd(h)?.client;
    let mut rc = RectL::default();
    let some = unsafe { WinQueryUpdateRect(c, &mut rc) } != 0 && rc.r > rc.l && rc.t > rc.b;
    let ch = client_height(c);
    some.then_some([rc.l, ch - rc.t, rc.r, ch - rc.b])
}

pub fn owned_popups(h: u16) -> Vec<u16> {
    u().wnds.iter().filter(|w| w.parent == h && w.style & WS_CHILD == 0).map(|w| w.hwnd).collect()
}

/// Is a message waiting in the thread's queue? (Messages sent to it are
/// answered on the way.)
pub fn input_waiting() -> bool {
    let mut q = QMsg::default();
    unsafe { WinPeekMsg(queue().hab, &mut q, 0, 0, 0, PM_NOREMOVE) != 0 || ready_char(0, 0, 0, false).is_some() }
}

/// GetQueueStatus's QS_* bits: the kinds of messages waiting. Only those:
/// Word looks for QS_SENDMESSAGE before each PeekMessage and does not
/// peek while it is set (a waiting key must not set it, or Word never
/// gets the key).
pub fn queue_status() -> u32 {
    let pm = unsafe { WinQueryQueueStatus(HWND_DESKTOP) };
    // PM's QS_KEY, _MOUSEMOVE, _MOUSEBUTTON, _POSTMSG, _TIMER, _PAINT and
    // _SENDMSG; posted messages are QS_ALLPOSTMESSAGE too.
    let paint = internal_paint(0, false).map_or(0, |_| 0x20) | ready_char(0, 0, 0, false).map_or(0, |_| 0x108);
    [(0x01, 0x01), (0x04, 0x02), (0x02, 0x04), (0x20, 0x108), (0x08, 0x10), (0x10, 0x20), (0x400, 0x40)].iter().filter(|b| pm & b.0 != 0).fold(paint, |a, b| a | b.1)
}

pub fn top_levels() -> Vec<u16> {
    u().wnds.iter().filter(|w| w.style & WS_CHILD == 0).map(|w| w.hwnd).collect()
}

/// The windows a thread made.
pub fn of_thread(tid: u32) -> Vec<u16> {
    u().wnds.iter().filter(|w| w.tid == tid).map(|w| w.hwnd).collect()
}

pub fn all() -> Vec<u16> {
    u().wnds.iter().map(|w| w.hwnd).collect()
}

/// Put a child window in its place among its siblings after a change of
/// its z-order: on top (0), at the bottom (1) or below `after`.
pub fn restack(h: u16, after: u32) {
    let v = &mut u().wnds;
    let Some(i) = v.iter().position(|w| w.hwnd == h && w.style & WS_CHILD != 0) else { return };
    if after == h as u32 {
        return;
    }
    let w = v.remove(i);
    let sibling = |x: &Box<Wnd>| x.parent == w.parent && x.style & WS_CHILD != 0;
    let at = match after {
        0 | 0xffff_ffff | 0xffff_fffe => v.iter().position(sibling),
        1 => v.iter().rposition(sibling).map(|k| k + 1),
        a => v.iter().position(|x| x.hwnd as u32 == a & 0xffff && sibling(x)).map(|k| k + 1),
    };
    v.insert(at.unwrap_or(i), w);
}

/// The child windows of a window, in z-order (a new one is the last, as
/// on Windows).
pub fn children(h: u16) -> Vec<u16> {
    u().wnds.iter().filter(|w| w.parent == h && w.style & WS_CHILD != 0).map(|w| w.hwnd).collect()
}

pub fn is_child_style(h: u16) -> bool {
    wnd(h).is_some_and(|w| w.style & WS_CHILD != 0)
}

/// The top-level window a window is in.
pub fn top_level(h: u16) -> u16 {
    let mut h = h;
    for _ in 0..64 {
        match wnd(h) {
            Some(w) if w.style & WS_CHILD != 0 && w.parent != 0 => h = w.parent,
            _ => return h,
        }
    }
    h
}

/// The client height of a PM window (for y-down coordinates).
pub fn client_height(pm: u32) -> i32 {
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(pm, &mut r) };
    r.t - r.b
}

pub fn client_size(h: u16) -> (i32, i32) {
    let Some(c) = wnd(h).map(|w| w.client) else { return (0, 0) };
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(c, &mut r) };
    (r.r - r.l, r.t - r.b)
}

pub fn screen_size() -> (i32, i32) {
    unsafe { (WinQuerySysValue(HWND_DESKTOP, SV_CXSCREEN), WinQuerySysValue(HWND_DESKTOP, SV_CYSCREEN)) }
}

// ---- Window procedures ----

/// The built-in procedures: (their address for programs, the Rust
/// procedure). Their addresses are their exports' (stdcall thunks).
pub type Native = fn(u16, u16, usize, usize) -> usize;

static NATIVES: Global<Vec<(usize, Native)>> = Global::new(Vec::new());

pub fn add_native(addr: usize, f: Native) {
    NATIVES.get().push((addr, f));
}

pub fn native(p: usize) -> Option<Native> {
    NATIVES.get().iter().find(|n| n.0 == p).map(|n| n.1)
}

pub fn is_native(p: usize) -> bool {
    native(p).is_some()
}

pub fn native_depth() -> u32 {
    u().native_depth
}

// ---- 16-bit procedures ----

/// The 16-bit procedures of a Windows 3.x task (WIN16, kern.rs), as
/// W32USER keeps them: 0xFFFF0000 + their index here, as Wine's winproc
/// handles (no code is at those addresses). WIN16 converts 16:16
/// procedure addresses to these and back, and the host calls them.
static PROCS16: Global<Vec<u32>> = Global::new(Vec::new());

pub fn proc16(far: u32) -> usize {
    if far == 0 {
        return 0;
    }
    let v = PROCS16.get();
    let i = v.iter().position(|&f| f == far).unwrap_or_else(|| {
        v.push(far);
        v.len() - 1
    });
    0xffff_0000 | i
}

/// The 16:16 address of a 16-bit procedure's handle.
pub fn far16(p: usize) -> Option<u32> {
    if p >> 16 != 0xffff {
        return None;
    }
    PROCS16.get().get((p & 0xffff) as usize).copied()
}

/// Rs2W32Proc16(far): the handle of a 16-bit procedure (0 for 0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32Proc16(far: u32) -> usize {
    proc16(far)
}

/// Rs2W32Far16(proc): a 16-bit procedure's 16:16 address, 0 if `proc`
/// is not one.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32Far16(p: usize) -> u32 {
    far16(p).unwrap_or(0)
}

/// Call a procedure of the shape (a, b, c, d): a window, dialog or timer
/// procedure, the program's (stdcall) or a 16-bit one through the host.
pub fn call_proc4(p: usize, a: usize, b: usize, c: usize, d: usize) -> usize {
    if let Some(f) = far16(p) {
        return crate::kern::host().map_or(0, |hst| unsafe { (hst.call16)(0, f, a, b, c, d) });
    }
    call4(p, a, b, c, d)
}

/// A font enumeration callback (ENUMLOGFONT, NEWTEXTMETRIC, type,
/// lParam): a 16-bit one through the host (kind 3).
pub fn call_enum_font(p: usize, lf: usize, tm: usize, ty: u32, lp: usize) -> u32 {
    if let Some(f) = far16(p) {
        return crate::kern::host().map_or(0, |h| unsafe { (h.call16)(3, f, lf, tm, ty as usize, lp) } as u32);
    }
    call4(p, lf, tm, ty as usize, lp) as u32
}

/// Call a window procedure with a message in its own form.
fn raw_call(p: usize, h: u16, m: u16, wp: usize, lp: usize) -> usize {
    if p == 0 {
        return 0;
    }
    if let Some(f) = native(p) {
        if crate::tracing() {
            trace(format_args!("W32 msg {h:#x} {m:#x} {wp:#x} {lp:#x} (built-in)"));
        }
        u().native_depth += 1;
        let r = f(h, m, wp, lp);
        u().native_depth -= 1;
        return r;
    }
    if crate::tracing() {
        trace(format_args!("W32 msg {h:#x} {m:#x} {wp:#x} {lp:#x} proc {p:#x}"));
    }
    call_proc4(p, h as usize, m as usize, wp, lp)
}

/// Call a procedure that takes the W (`proc_wide`) or A form with a
/// message in the W (`args_wide`) or A form, converting the text of the
/// messages that carry it.
pub fn call_conv(p: usize, proc_wide: bool, h: u16, m: u16, wp: usize, lp: usize, args_wide: bool) -> usize {
    let proc_wide = proc_wide && !is_native(p);
    if proc_wide == args_wide {
        return raw_call(p, h, m, wp, lp);
    }
    match m {
        W_SETTEXT | W_SETTINGCHANGE if lp != 0 => {
            if args_wide {
                let s = z(&crate::narrow(unsafe { crate::wstr(lp as *const u16) }));
                raw_call(p, h, m, wp, s.as_ptr() as usize)
            } else {
                let s = crate::zw(&crate::to_wide(unsafe { crate::cstr(lp as *const u8) }));
                raw_call(p, h, m, wp, s.as_ptr() as usize)
            }
        }
        W_GETTEXT if lp != 0 && wp != 0 => {
            if args_wide {
                // The A procedure fills bytes; the caller wants UTF-16.
                let mut b = alloc::vec![0u8; wp as usize * 2 + 1];
                raw_call(p, h, m, b.len() as usize, b.as_mut_ptr() as usize);
                let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                let w = crate::to_wide(&b[..n]);
                crate::copy_out_w(&w, lp as *mut u16, wp as i32) as usize
            } else {
                let mut b = alloc::vec![0u16; wp as usize + 1];
                raw_call(p, h, m, b.len() as usize, b.as_mut_ptr() as usize);
                let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                let a = crate::narrow(&b[..n]);
                crate::copy_out(&a, lp as *mut u8, wp as i32) as usize
            }
        }
        W_NCCREATE | W_CREATE if lp != 0 => {
            // CREATESTRUCT: the name and class converted.
            let mut cs = unsafe { (lp as *const CreateStruct).read_unaligned() };
            let conv = |v: usize| -> Option<Vec<u8>> {
                if v >> 16 == 0 {
                    return None;
                }
                Some(if args_wide {
                    z(&crate::narrow(unsafe { crate::wstr(v as *const u16) }))
                } else {
                    let w = crate::zw(&crate::to_wide(unsafe { crate::cstr(v as *const u8) }));
                    w.iter().flat_map(|c| c.to_le_bytes()).collect()
                })
            };
            let (name, class) = (conv(cs.name), conv(cs.class));
            if let Some(n) = &name {
                cs.name = n.as_ptr() as usize;
            }
            if let Some(c) = &class {
                cs.class = c.as_ptr() as usize;
            }
            let r = raw_call(p, h, m, wp, &raw const cs as usize);
            // (A procedure may change lpCreateParams' fields: none kept.)
            r
        }
        // A string in lParam: list and combo boxes' items to add, insert,
        // find or select, CB_DIR/LB_DIR's pattern, EM_REPLACESEL's text
        // (not an owner-drawn box's item data).
        0x143 | 0x145 | 0x14a | 0x14c | 0x14d | 0x158 | 0x180 | 0x181 | 0x18c | 0x18d | 0x18f | 0x196 | 0x1a2 | 0x00c2 if lp != 0 && holds_strings(h, m) => {
            if args_wide {
                let s = z(&crate::narrow(unsafe { crate::wstr(lp as *const u16) }));
                raw_call(p, h, m, wp, s.as_ptr() as usize)
            } else {
                let s = crate::zw(&crate::to_wide(unsafe { crate::cstr(lp as *const u8) }));
                raw_call(p, h, m, wp, s.as_ptr() as usize)
            }
        }
        // An item's text into lParam's buffer (no size given: the item's
        // length is asked first): CB_GETLBTEXT, LB_GETTEXT.
        0x148 | 0x189 if lp != 0 && holds_strings(h, m) => {
            let len_msg = if m == 0x148 { 0x149 } else { 0x18a };
            let n = raw_call(p, h, len_msg, wp, 0);
            if n as i32 <= 0 {
                return raw_call(p, h, m, wp, lp);
            }
            let n = n as usize;
            if args_wide {
                let mut b = alloc::vec![0u8; n + 2];
                let r = raw_call(p, h, m, wp, b.as_mut_ptr() as usize);
                if r as i32 <= 0 {
                    return r;
                }
                let k = b.iter().position(|&c| c == 0).unwrap_or(n);
                let w = crate::to_wide(&b[..k]);
                crate::copy_out_w(&w, lp as *mut u16, w.len() as i32 + 1) as usize
            } else {
                let mut b = alloc::vec![0u16; n + 2];
                let r = raw_call(p, h, m, wp, b.as_mut_ptr() as usize);
                if r as i32 <= 0 {
                    return r;
                }
                let k = b.iter().position(|&c| c == 0).unwrap_or(n);
                let a = crate::narrow(&b[..k]);
                crate::copy_out(&a, lp as *mut u8, a.len() as i32 + 1) as usize
            }
        }
        // EM_GETLINE: the buffer's first WORD is its size.
        0x00c4 if lp != 0 => {
            let n = unsafe { (lp as *const u16).read_unaligned() }.max(1) as usize;
            if args_wide {
                let mut b = alloc::vec![0u8; n * 2 + 2];
                b[0..2].copy_from_slice(&((n * 2) as u16).to_le_bytes());
                let r = raw_call(p, h, m, wp, b.as_mut_ptr() as usize) as usize;
                let w = crate::to_wide(&b[..r.min(b.len())]);
                let k = w.len().min(n);
                for (i, c) in w[..k].iter().enumerate() {
                    unsafe { (lp as *mut u16).add(i).write_unaligned(*c) };
                }
                k as usize
            } else {
                let mut b = alloc::vec![0u16; n + 1];
                b[0] = n as u16;
                let r = raw_call(p, h, m, wp, b.as_mut_ptr() as usize) as usize;
                let a = crate::narrow(&b[..r.min(b.len())]);
                let k = a.len().min(n);
                unsafe { core::ptr::copy_nonoverlapping(a.as_ptr(), lp as *mut u8, k) };
                k as usize
            }
        }
        W_CHAR | W_SYSCHAR | W_DEADCHAR => {
            let c = if args_wide {
                let a = crate::narrow(&[wp as u16]);
                a.first().copied().unwrap_or(b'?') as u32
            } else {
                crate::to_wide(&[wp as u8]).first().copied().unwrap_or(0x3f) as u32
            };
            raw_call(p, h, m, c as usize, lp)
        }
        _ => raw_call(p, h, m, wp, lp),
    }
}

/// Whether a list or combo box message's lParam is a string: not for an
/// owner-drawn box without LBS_HASSTRINGS/CBS_HASSTRINGS (item data).
fn holds_strings(h: u16, m: u16) -> bool {
    let s = wnd(h).map_or(0, |w| w.style);
    match m {
        0x140..=0x165 => s & 0x30 == 0 || s & 0x200 != 0,
        0x180..=0x1b0 => s & 0x30 == 0 || s & 0x40 != 0,
        _ => true,
    }
}

/// Deliver a message to a window's procedure (A form unless `wide`).
pub fn deliver(hwnd: u16, msg: u16, wp: usize, lp: usize, wide: bool) -> usize {
    if msg == 0x03e4 {
        // (A WM_DDE_INITIATE broadcast was answered: progman.rs.)
        crate::progman::note_ack();
    }
    let Some((p, uni, t)) = wnd(hwnd).map(|w| (w.proc_, w.unicode, w.tid)) else { return 0 };
    if t != tid() {
        // Another thread's window: its thread takes the message.
        let c = wnd(hwnd).map_or(0, |w| w.client);
        return pm_send(c, if wide { XSEND_W } else { XSEND_A } | msg as u32, wp, lp);
    }
    // WH_CALLWNDPROC hooks see it first, and may change the window's
    // procedure (subclassing a window being created).
    if crate::hook::has(crate::hook::WH_CALLWNDPROC) || crate::kern::host().is_some() {
        crate::hook::sending(hwnd, msg, wp, lp);
        crate::kern::observe(crate::hook::WH_CALLWNDPROC, &Msg { hwnd: hwnd as u32, msg: msg as u32, wp, lp, ..Default::default() });
        let Some((p, uni)) = wnd(hwnd).map(|w| (w.proc_, w.unicode)) else { return 0 };
        return call_conv(p, uni, hwnd, msg, wp, lp, wide);
    }
    call_conv(p, uni, hwnd, msg, wp, lp, wide)
}

/// Send a message (A form) to a window: its procedure, now.
pub fn send(hwnd: u16, msg: u16, wp: usize, lp: usize) -> usize {
    if hwnd == 0xffff || wnd(hwnd).is_none() {
        // All top-level windows, or another task's window (the host).
        if let Some(r) = crate::kern::send_foreign(hwnd as u32, msg as u32, wp, lp) {
            return r;
        }
    }
    if hwnd == 0xffff {
        for h in top_levels() {
            send(h, msg, wp, lp);
        }
        return 0;
    }
    deliver(hwnd, msg, wp, lp, false)
}

/// CREATESTRUCT.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CreateStruct {
    pub param: usize,
    pub hinst: usize,
    pub menu: usize,
    pub parent: usize,
    pub cy: i32,
    pub cx: i32,
    pub y: i32,
    pub x: i32,
    pub style: u32,
    pub name: usize,
    pub class: usize,
    pub exstyle: u32,
}

/// WINDOWPOS.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WindowPos {
    pub hwnd: usize,
    pub after: usize,
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub fl: u32,
}

/// WM_COMMAND notification from a control to its parent.
pub fn notify(ctl: u16, code: u16) {
    let Some((parent, id)) = wnd(ctl).map(|w| (w.parent, w.id)) else { return };
    send(parent, W_COMMAND, ((code as u32) << 16 | (id & 0xffff) as u32) as usize, ctl as usize);
}

/// Send a translated PM message: DefWindowProc for it goes to PM.
fn send_inflight(hwnd: u16, msg: u16, wp: usize, lp: usize, q: QMsg) -> usize {
    u().inflight.push(InFlight { hwnd, msg, q });
    let r = send(hwnd, msg, wp, lp);
    u().inflight.pop();
    r
}

/// Free the destroyed windows (when no built-in procedure runs).
pub fn collect() {
    if u().native_depth == 0 {
        u().gone.clear();
    }
}

/// Remember the form of a procedure a window had (subclassing).
pub fn note_proc(p: usize, wide: bool) {
    let v = &mut u().procs;
    if let Some(e) = v.iter_mut().find(|e| e.0 == p) {
        e.1 = wide;
    } else {
        v.push((p, wide));
    }
}

/// Whether a procedure takes W messages, if known.
pub fn proc_form(p: usize) -> Option<bool> {
    if is_native(p) {
        return Some(false);
    }
    u().procs.iter().find(|e| e.0 == p).map(|e| e.1).or_else(|| u().classes.iter().find(|c| c.proc_ == p).map(|c| c.unicode))
}

// ---- Classes ----

/// PM's classes and the built-in Windows classes, when the first queue
/// of the process is made.
pub fn queue_created(hab: u32) {
    unsafe {
        // CS_MOVENOTIFY: WM_MOVE when a window moves.
        WinRegisterClass(hab, client_class().as_ptr(), pm_proc(pm_wndproc), 0x0001, 4);
        WinRegisterClass(hab, b"Win32Frame\0".as_ptr(), pm_proc(frame_proc), 0, 4);
    }
    crate::scroll::register(hab);
    if core::mem::replace(&mut u().pm_registered, true) {
        return;
    }
    crate::user32::register_builtin();
}

/// The PM class of the windows' client windows: `Win16Wnd` in a Windows
/// 3.x task (WIN16's DDE and clipboard know other tasks' windows by it),
/// else `Win32Wnd`.
pub fn client_class() -> &'static [u8] {
    if crate::kern::host().is_some() { b"Win16Wnd\0" } else { b"Win32Wnd\0" }
}

/// What RegisterClass(Ex) is given.
pub struct NewClass {
    pub name: Vec<u8>,
    pub style: u32,
    pub proc_: usize,
    pub unicode: bool,
    pub cls_extra: u32,
    pub wnd_extra: u32,
    pub hinst: usize,
    pub icon: u32,
    pub icon_sm: u32,
    pub cursor: u32,
    pub brush: u32,
    pub menu: Option<Name>,
}

/// RegisterClass: the class atom (0: one of the name is there).
pub fn register_class(c: NewClass) -> u16 {
    let name = c.name.to_ascii_uppercase();
    if name.is_empty() {
        return 0;
    }
    let s = u();
    let global = c.style & CS_GLOBALCLASS != 0;
    if s.classes.iter().any(|k| k.name == name && k.hinst != 0 && (k.hinst == c.hinst || global && k.style & CS_GLOBALCLASS != 0)) {
        return crate::fail(1410, 0); // ERROR_CLASS_ALREADY_EXISTS
    }
    if crate::tracing() {
        trace(format_args!("W32 RegisterClass {} instance {:#x} style {:#x}", name.iter().map(|&c| c as char).collect::<alloc::string::String>(), c.hinst, c.style));
    }
    let atom = s.next_atom;
    s.next_atom += 1;
    s.classes.push(Class {
        name,
        atom,
        style: c.style,
        proc_: c.proc_,
        unicode: c.unicode,
        cls_extra: alloc::vec![0; c.cls_extra.min(4096) as usize],
        wnd_extra: c.wnd_extra.min(4096),
        hinst: c.hinst,
        icon: c.icon,
        icon_sm: c.icon_sm,
        cursor: c.cursor,
        brush: c.brush,
        menu: c.menu,
    });
    atom
}

/// A built-in class (no instance).
pub fn register_system(name: &[u8], atom: u16, style: u32, proc_: usize, extra: u32, cursor: u32, brush: u32) {
    u().classes.push(Class {
        name: name.to_vec(),
        atom,
        style,
        proc_,
        unicode: false,
        cls_extra: Vec::new(),
        wnd_extra: extra,
        hinst: 0,
        icon: 0,
        icon_sm: 0,
        cursor,
        brush,
        menu: None,
    });
}

/// A class name or atom as given (an A or W pointer).
pub enum ClassName {
    Atom(u16),
    Name(Vec<u8>),
}

impl ClassName {
    pub fn of(p: usize, wide: bool) -> ClassName {
        if p >> 16 == 0 {
            return ClassName::Atom(p as u16);
        }
        let n = if wide { crate::wide_str(p).unwrap_or_default() } else { far_str(p).unwrap_or(b"").to_vec() };
        ClassName::Name(n)
    }
}

/// A class's name (upper case).
pub fn class_name(ci: usize) -> Option<Vec<u8>> {
    u().classes.get(ci).map(|c| c.name.clone())
}

/// A class as Windows finds it for a module: the module's own classes,
/// then the global ones (CS_GLOBALCLASS), then the system's.
pub fn find_class(name: &ClassName, hinst: usize) -> Option<usize> {
    let s = u();
    let hit = |c: &Class| match name {
        ClassName::Name(n) => !c.name.is_empty() && c.name.eq_ignore_ascii_case(n),
        ClassName::Atom(a) => c.atom == *a && *a != 0,
    };
    let exe = crate::kern::exe();
    let given = hinst;
    let hinst = if hinst == 0 { exe } else { hinst };
    s.classes
        .iter()
        .position(|c| hit(c) && c.hinst == hinst && c.hinst != 0)
        .or_else(|| s.classes.iter().position(|c| hit(c) && c.hinst != 0 && c.style & CS_GLOBALCLASS != 0))
        .or_else(|| s.classes.iter().position(|c| hit(c) && c.hinst == 0))
        // No module given: the class of that name registered last. (A
        // module's own class is never another module's: Delphi and its
        // component library each register TPanel, with their own
        // procedures.)
        .or_else(|| (given == 0).then(|| s.classes.iter().rposition(|c| hit(c))).flatten())
}

pub fn class(i: usize) -> Option<&'static mut Class> {
    u().classes.get_mut(i)
}

pub fn unregister_class(name: &ClassName, hinst: usize) -> bool {
    let Some(i) = find_class(name, hinst) else { return false };
    if u().classes[i].hinst == 0 || u().wnds.iter().any(|w| w.class == i) {
        return false;
    }
    // (Indexes stay: the class is emptied, not removed.)
    let c = &mut u().classes[i];
    c.name.clear();
    c.atom = 0;
    true
}

// ---- Creating windows ----

fn pm_clip_children(style: u32) -> u32 {
    if style & WS_CLIPCHILDREN != 0 { crate::pm::WS_CLIPCHILDREN } else { 0 }
}

fn frame_flags(style: u32, exstyle: u32, owned: bool) -> u32 {
    let mut f = FCF_NOBYTEALIGN;
    if style & WS_CAPTION == WS_CAPTION {
        f |= FCF_TITLEBAR;
        if !owned && exstyle & WS_EX_TOOLWINDOW == 0 {
            f |= FCF_TASKLIST;
        }
    }
    if style & WS_SYSMENU != 0 {
        f |= FCF_SYSMENU;
    }
    if style & WS_CAPTION == WS_CAPTION && style & WS_MINIMIZEBOX != 0 {
        f |= FCF_MINBUTTON;
    }
    if style & WS_CAPTION == WS_CAPTION && style & WS_MAXIMIZEBOX != 0 {
        f |= FCF_MAXBUTTON;
    }
    if style & WS_THICKFRAME != 0 {
        f |= FCF_SIZEBORDER;
    } else if style & WS_DLGFRAME != 0 || exstyle & WS_EX_DLGMODALFRAME != 0 {
        f |= FCF_DLGBORDER;
    } else if style & WS_BORDER != 0 {
        f |= FCF_BORDER;
    }
    f
}

/// The non-client insets (left, top, right, bottom) of a window style
/// (AdjustWindowRect).
pub fn frame_insets(style: u32, exstyle: u32, menu: bool) -> (i32, i32, i32, i32) {
    let q = |v| unsafe { WinQuerySysValue(HWND_DESKTOP, v) };
    let b = if style & WS_THICKFRAME != 0 {
        q(SV_CXSIZEBORDER)
    } else if style & WS_DLGFRAME != 0 || exstyle & WS_EX_DLGMODALFRAME != 0 {
        q(SV_CXDLGFRAME)
    } else if style & WS_BORDER != 0 {
        q(SV_CXBORDER)
    } else {
        0
    };
    let edge = if exstyle & WS_EX_CLIENTEDGE != 0 { 2 } else { 0 };
    let mut top = b + edge;
    if style & WS_CAPTION == WS_CAPTION {
        top += q(SV_CYTITLEBAR);
    }
    if menu {
        top += q(SV_CYMENU);
    }
    let r = b + edge + if style & WS_VSCROLL != 0 { q(SV_CXVSCROLL) } else { 0 };
    let bb = b + edge + if style & WS_HSCROLL != 0 { q(SV_CYHSCROLL) } else { 0 };
    (b + edge, top, r, bb)
}

fn caption_height(nc: u32) -> i32 {
    if nc & WS_CAPTION == WS_CAPTION { unsafe { WinQuerySysValue(HWND_DESKTOP, SV_CYTITLEBAR) } } else { 0 }
}

/// The border of a plain window (WS_THICKFRAME, WS_DLGFRAME, WS_BORDER,
/// WS_EX_CLIENTEDGE's sunken edge: bit 31 of `nc` here).
fn plain_border(nc: u32) -> i32 {
    let q = |v| unsafe { WinQuerySysValue(HWND_DESKTOP, v) };
    let edge = if nc & 0x8000_0000 != 0 { 2 } else { 0 };
    edge + if nc & WS_THICKFRAME != 0 {
        q(SV_CXSIZEBORDER)
    } else if nc & WS_DLGFRAME != 0 {
        q(SV_CXDLGFRAME)
    } else if nc & WS_BORDER != 0 {
        q(SV_CXBORDER).max(1)
    } else {
        0
    }
}

/// Is a window of this style a PM frame (rather than a plain window)?
fn is_framed(style: u32) -> bool {
    style & WS_CHILD == 0 && (style & WS_POPUP == 0 || style & WS_CAPTION == WS_CAPTION || style & (WS_THICKFRAME | WS_DLGFRAME) != 0)
}

/// What CreateWindowEx is given.
pub struct Create {
    pub exstyle: u32,
    pub class: usize,
    pub title: Vec<u8>,
    /// The title and class as the program gave them (for CREATESTRUCT).
    pub title_arg: usize,
    pub class_arg: usize,
    /// Those are W strings.
    pub wide: bool,
    pub style: u32,
    pub pos: [i32; 4],
    pub parent: u16,
    /// The menu (top-level windows) or the ID (child windows).
    pub menu: u32,
    pub hinst: usize,
    pub param: usize,
}

/// Create a window: the PM windows, the table entry, WM_NCCREATE and
/// WM_CREATE, WM_SIZE and WM_MOVE; shown if WS_VISIBLE.
pub fn create(c: &Create) -> u16 {
    let ci = c.class;
    let (cproc, cextra, cuni) = {
        let cl = &u().classes[ci];
        (cl.proc_, cl.wnd_extra, cl.unicode)
    };
    queue();
    let mut style = c.style;
    // An overlapped window has a caption and a border.
    if style & (WS_CHILD | WS_POPUP) == 0 {
        style |= WS_CAPTION;
    }
    let text = z(&c.title);
    let [mut x, mut y, mut cx, mut cy] = c.pos;
    let child = style & WS_CHILD != 0;
    let parent = c.parent;
    // An MDI child is a PM frame inside the MDI client (mdi.rs).
    let mdi_child = child && style & WS_CAPTION == WS_CAPTION && crate::mdi::is_client(parent);
    let framed = is_framed(style) || mdi_child;
    let edge = if c.exstyle & WS_EX_CLIENTEDGE != 0 { 0x8000_0000 } else { 0 };
    let nc = if mdi_child { 0 } else { style & (WS_BORDER | WS_DLGFRAME | WS_THICKFRAME | WS_VSCROLL | WS_HSCROLL | if child { WS_CAPTION } else { 0 }) | edge };
    // A child's parent may be another process's window, as on Windows
    // (Office's balloon controls live in Microsoft Agent's balloon): PM's
    // windows are the system's.
    let parent_pm = wnd(parent).map(|w| w.client).or_else(|| crate::foreign::pm(parent as u32));
    if child && parent_pm.is_none() {
        if crate::tracing() {
            trace(format_args!("W32 CreateWindow: child of no window {parent:#x}"));
        }
        return crate::fail(1406, 0); // ERROR_TLW_WITH_WSCHILD
    }
    let (sx, sy) = screen_size();
    if !child {
        if x == CW_USEDEFAULT {
            let s = u();
            let k = s.cascade % 8;
            s.cascade += 1;
            x = 24 + 24 * k;
            y = 24 + 24 * k;
        }
        if cx == CW_USEDEFAULT {
            cx = sx * 3 / 4;
            cy = sy * 3 / 4;
        }
    } else {
        if x == CW_USEDEFAULT {
            x = 0;
            y = 0;
        }
        if cx == CW_USEDEFAULT {
            cx = 0;
            cy = 0;
        }
    }
    let (frame, client) = if framed {
        let mut fcf = frame_flags(style, c.exstyle, parent != 0);
        let mut client = 0;
        let pm_parent = if mdi_child { wnd(parent).map_or(HWND_DESKTOP, |w| w.client) } else { HWND_DESKTOP };
        let fs = if mdi_child { WS_CLIPSIBLINGS } else { 0 };
        let f = unsafe { WinCreateStdWindow(pm_parent, fs, &mut fcf, client_class().as_ptr(), text.as_ptr(), pm_clip_children(style), 0, 0, &mut client) };
        if f != 0 {
            let old = unsafe { WinSubclassWindow(f, pm_proc(std_frame_proc)) };
            STD_FRAME_PROC.store(old, core::sync::atomic::Ordering::Relaxed);
        }
        (f, client)
    } else {
        let pm_parent = if child { parent_pm.unwrap_or(0) } else { HWND_DESKTOP };
        let ph = if child { client_height(pm_parent) } else { sy };
        let pmy = ph - y - cy;
        let behind = if child { HWND_BOTTOM } else { HWND_TOP };
        let siblings = if !child || style & W_CLIPSIBLINGS != 0 { WS_CLIPSIBLINGS } else { 0 };
        let clip = pm_clip_children(style) | siblings;
        if nc != 0 {
            let f = unsafe { WinCreateWindow(pm_parent, b"Win32Frame\0".as_ptr(), text.as_ptr(), crate::pm::WS_CLIPCHILDREN | siblings, x, pmy, cx, cy, pm_parent, behind, c.menu, core::ptr::null(), core::ptr::null()) };
            let cl = unsafe { WinCreateWindow(f, client_class().as_ptr(), text.as_ptr(), clip | crate::pm::WS_VISIBLE, 0, 0, cx, cy, f, HWND_TOP, FID_CLIENT, core::ptr::null(), core::ptr::null()) };
            (f, cl)
        } else {
            let h = unsafe { WinCreateWindow(pm_parent, client_class().as_ptr(), text.as_ptr(), clip, x, pmy, cx, cy, pm_parent, behind, c.menu, core::ptr::null(), core::ptr::null()) };
            (h, h)
        }
    };
    if frame == 0 || client == 0 {
        return crate::fail(8, 0);
    }
    let s = u();
    // An HWND no window in the system has (foreign.rs), else one this
    // process does not use.
    let hwnd = match crate::foreign::alloc_hwnd(client, s.next_hwnd) {
        Some(h) => h,
        None => {
            let mut hwnd = s.next_hwnd;
            while s.wnds.iter().any(|w| w.hwnd == hwnd) {
                hwnd = hwnd.wrapping_add(4).max(0x4004);
            }
            hwnd
        }
    };
    s.next_hwnd = hwnd.wrapping_add(4).max(0x4004);
    crate::foreign::set_class(hwnd, &s.classes[ci].name);
    crate::foreign::set_title(hwnd, &c.title);
    s.wnds.push(Box::new(Wnd {
        hwnd,
        frame,
        client,
        class: ci,
        proc_: cproc,
        unicode: cuni,
        style: style & !WS_VISIBLE,
        exstyle: c.exstyle,
        parent,
        id: if child { crate::handle(c.menu) } else { 0 },
        hinst: c.hinst,
        user_data: 0,
        extra: alloc::vec![0; cextra as usize],
        text: c.title.clone(),
        menu: 0,
        framed,
        nc,
        data: None,
        vsb: None,
        hsb: None,
        props: Vec::new(),
        created: false,
        need_size: style & (WS_CHILD | WS_POPUP) == 0,
        moved_to: None,
        internal_paint: false,
        tid: tid(),
        icons: (0, 0),
        destroying: false,
        rgn: None,
        ncx: None,
        nc_create: false,
        nc_busy: false,
    }));
    if !child && parent != 0 {
        let of = wnd(top_level(parent)).map_or(0, |w| w.frame);
        unsafe { WinSetOwner(frame, of) };
    }
    // A plain pop-up is not activated by PM when clicked: get_message
    // asks it first (WM_MOUSEACTIVATE), as Windows does, and Delphi's
    // menus say no (else the window they drop from comes up over them).
    if !child && !framed && style & WS_POPUP != 0 {
        unsafe { crate::pm::WinSetWindowBits(frame, crate::pm::QWL_STYLE, crate::pm::NOACTIVATE, crate::pm::NOACTIVATE) };
    }
    let bars = if framed { style } else { nc };
    if bars & WS_VSCROLL != 0 {
        crate::scroll::create_bar(hwnd, true);
    }
    if bars & WS_HSCROLL != 0 {
        crate::scroll::create_bar(hwnd, false);
    }
    if framed {
        // The menu: the one given, or the class's.
        let m = if child {
            0
        } else if c.menu != 0 {
            c.menu
        } else {
            let name = u().classes[ci].menu.clone();
            name.map_or(0, |n| crate::menu::load(c.hinst, &n) as u32)
        };
        if m != 0 {
            crate::menu::set_menu(hwnd, m);
        }
        let ph = if mdi_child { wnd(parent).map_or(sy, |w| client_height(w.client)) } else { sy };
        unsafe {
            WinSendMsg(frame, WM_UPDATEFRAME, 0, 0);
            WinSetWindowPos(frame, HWND_TOP, x, ph - y - cy, cx, cy, SWP_MOVE | SWP_SIZE);
        }
    } else {
        layout_frame(hwnd);
    }
    if style & WS_DISABLED != 0 && !child {
        unsafe { WinEnableWindow(frame, 0) };
    }
    if child && c.exstyle & WS_EX_TRANSPARENT != 0 {
        unsafe { WinSetWindowBits(frame, QWL_STYLE, crate::pm::TRANSPARENT, crate::pm::TRANSPARENT) };
    }
    // WM_NCCREATE and WM_CREATE get a CREATESTRUCT (the strings in the
    // form they were given).
    let cs = CreateStruct {
        param: c.param,
        hinst: c.hinst,
        menu: crate::handle(c.menu),
        parent: parent as usize,
        cy,
        cx,
        y,
        x,
        style,
        name: if c.title_arg != 0 { c.title_arg } else { text.as_ptr() as usize },
        class: if c.class_arg != 0 { c.class_arg } else { u().classes[ci].atom as usize },
        exstyle: c.exstyle,
    };
    let wide_args = c.wide && c.title_arg != 0;
    let csp = &raw const cs as usize;
    if let Some(w) = wnd(hwnd) {
        w.created = true;
    }
    // WH_CBT's HCBT_CREATEWND (CBT_CREATEWND: the CREATESTRUCT and the
    // window it goes after) before the window's first message: MFC
    // registers its classes with DefWindowProc and subclasses each window
    // to its own procedure here. A nonzero answer refuses the window.
    if crate::hook::has(crate::hook::WH_CBT) {
        let cbt: [usize; 2] = [csp, 0];
        if crate::hook::call(crate::hook::WH_CBT, crate::hook::HCBT_CREATEWND, hwnd as usize, cbt.as_ptr() as usize) != 0 {
            destroy_window(hwnd);
            return 0;
        }
    }
    let ok = deliver(hwnd, W_NCCREATE, 0, csp, wide_args) != 0 && {
        if let Some(w) = wnd(hwnd) {
            w.nc_create = true;
        }
        nc_calc_size(hwnd);
        if let Some(w) = wnd(hwnd) {
            w.nc_create = false;
        }
        wnd(hwnd).is_some()
    } && deliver(hwnd, W_CREATE, 0, csp, wide_args) as i32 != -1;
    if !ok || wnd(hwnd).is_none() {
        destroy_window(hwnd);
        return 0;
    }
    if !wnd(hwnd).is_some_and(|w| w.need_size) {
        send_size_move(hwnd);
    }
    if child && c.exstyle & WS_EX_NOPARENTNOTIFY == 0 {
        send(parent, W_PARENTNOTIFY, ((c.menu & 0xffff) << 16 | W_CREATE as u32) as usize, hwnd as usize);
    }
    // WS_MAXIMIZE without WS_VISIBLE: Windows maximizes the window, still
    // hidden, before CreateWindow returns (Word lays out its command bars
    // and document in the maximized client area before showing it).
    if style & (WS_VISIBLE | WS_MAXIMIZE | WS_CHILD) == WS_MAXIMIZE {
        if let Some(f) = wnd(hwnd).filter(|w| w.framed).map(|w| w.frame) {
            unsafe { WinSetWindowPos(f, HWND_TOP, 0, 0, 0, 0, SWP_MAXIMIZE) };
            send_size_move(hwnd);
        }
    }
    // WS_EX_TOPMOST: above every window that is not (PM keeps it so).
    if !child && c.exstyle & WS_EX_TOPMOST != 0 {
        unsafe { Rs2WinSetTopmost(frame, 1) };
    }
    if style & WS_VISIBLE != 0 && wnd(hwnd).is_some() {
        let cmd = if style & WS_MAXIMIZE != 0 { 3 } else if style & WS_MINIMIZE != 0 { 6 } else { 5 };
        show_window(hwnd, cmd);
    }
    if crate::tracing() {
        let cname: alloc::string::String = u().classes[ci].name.iter().map(|&c| c as char).collect();
        trace(format_args!("W32 CreateWindow -> {hwnd:#x} (PM {frame:#x}/{client:#x}) class {cname} parent {parent:#x} style {style:#x} ex {:#x} {x},{y} {cx}x{cy}", c.exstyle));
    }
    if crate::stack_class().is_some_and(|c| c.eq_ignore_ascii_case(&u().classes[ci].name)) {
        crate::trace_stack("W32 CreateWindow stack");
    }
    hwnd
}

/// The standard non-client insets (left, top, right, bottom) of a
/// window: its border, caption and scroll bars.
pub fn std_insets(h: u16) -> [i32; 4] {
    let Some(w) = wnd(h) else { return [0; 4] };
    let q = |v| unsafe { WinQuerySysValue(HWND_DESKTOP, v) };
    if w.framed {
        let (l, t, r, b) = frame_insets(w.style, w.exstyle, w.menu != 0);
        return [l, t, r, b];
    }
    let bd = plain_border(w.nc);
    let vs = w.vsb.as_ref().is_some_and(|b| b.shown);
    let hs = w.hsb.as_ref().is_some_and(|b| b.shown);
    let ov = (bd > 0) as i32;
    [bd, bd + caption_height(w.nc), bd + if vs { q(SV_CXVSCROLL) - ov } else { 0 }, bd + if hs { q(SV_CYHSCROLL) - ov } else { 0 }]
}

/// WM_NCCALCSIZE (at creation and on SWP_FRAMECHANGED) of a plain
/// window: what the program takes off beyond the standard parts becomes
/// `ncx`, and a window without a `Win32Frame` gets one.
pub fn nc_calc_size(h: u16) {
    if wnd(h).is_some_and(|w| !w.framed && !w.nc_create && w.style & WS_CHILD == 0 && (w.style & WS_CAPTION == WS_CAPTION || w.style & (WS_THICKFRAME | WS_DLGFRAME) != 0)) {
        make_framed(h);
    }
    let Some((framed, child, f)) = wnd(h).map(|w| (w.framed, w.style & WS_CHILD != 0, w.frame)) else { return };
    if framed {
        // A PM frame asks when it is formatted (nc_format). An MDI child
        // is as PM has it.
        if !child {
            if let Some(w) = wnd(h).filter(|w| !w.nc_create) {
                let fcf = frame_flags(w.style, w.exstyle, w.parent != 0);
                unsafe { Rs2WinSetFrameFlags(f, fcf) };
            }
            unsafe {
                WinSendMsg(f, WM_UPDATEFRAME, 0, 0);
                WinInvalidateRect(f, core::ptr::null(), 0);
            }
        }
        return;
    }
    let wr = window_rect(h);
    let mut rc = wr;
    send(h, W_NCCALCSIZE, 0, rc.as_mut_ptr() as usize);
    let std = std_insets(h);
    let got = [rc[0] - wr[0], rc[1] - wr[1], wr[2] - rc[2], wr[3] - rc[3]];
    let ex = [0, 1, 2, 3].map(|i| (got[i] - std[i]).max(0));
    let ncx = if ex == [0; 4] { None } else { Some(ex) };
    let Some(w) = wnd(h) else { return };
    if w.ncx == ncx && w.ncx.is_none() {
        return;
    }
    if crate::tracing() && w.ncx != ncx {
        trace(format_args!("W32 NCCALCSIZE {h:#x}: {ex:?} beyond the standard {std:?}"));
    }
    w.ncx = ncx;
    if ncx.is_some() && w.frame == w.client {
        give_frame(h);
    }
    layout_frame(h);
    if let Some(f) = wnd(h).map(|w| w.frame) {
        unsafe { WinInvalidateRect(f, core::ptr::null(), 0) };
    }
}

/// NCCALCSIZE_PARAMS.
#[repr(C)]
struct NcCalcSize {
    r: [[i32; 4]; 3],
    pos: usize,
}

/// A PM frame has placed its controls and its client (WM_FORMATFRAME's
/// SWPs): the window's style and its WM_NCCALCSIZE have the last word. A
/// program that draws its own title bar keeps the caption's style and
/// leaves the whole window to the client; the controls the client covers
/// are hidden (the frame shows them again when it no longer does).
fn nc_format(pmh: u32, h: u16, swps: &mut [Swp]) {
    let Some((client, style, first)) = wnd(h).filter(|w| !w.nc_busy).map(|w| (w.client, w.style, w.nc_create)) else { return };
    let ctl = |id| unsafe { WinWindowFromID(pmh, id) };
    let (title, sys, minmax, menu, vs) = (ctl(FID_TITLEBAR), ctl(FID_SYSMENU), ctl(FID_MINMAX), ctl(FID_MENU), ctl(FID_VERTSCROLL));
    let hide = |s: &mut Swp| s.fl = s.fl & !SWP_SHOW | SWP_HIDE;
    if style & WS_CAPTION != WS_CAPTION {
        // The caption's style was taken away: what is below moves up.
        let bar = swps.iter().filter(|s| s.hwnd != 0 && [title, sys, minmax].contains(&s.hwnd)).map(|s| s.cy).max().unwrap_or(0);
        for s in swps.iter_mut().filter(|s| s.hwnd != 0) {
            if [title, sys, minmax].contains(&s.hwnd) {
                hide(s);
            } else if s.hwnd == menu {
                s.y += bar;
            } else if s.hwnd == client || s.hwnd == vs {
                s.cy += bar;
            }
        }
    } else if style & WS_SYSMENU == 0 && sys != 0 {
        let cx = swps.iter().find(|s| s.hwnd == sys).map_or(0, |s| s.cx);
        for s in swps.iter_mut() {
            if s.hwnd == sys {
                hide(s);
            } else if s.hwnd == title {
                s.x -= cx;
                s.cx += cx;
            }
        }
    }
    let Some(c) = swps.iter().position(|s| s.hwnd == client) else { return };
    let mut now = Swp::default();
    unsafe { WinQueryWindowPos(pmh, &mut now) };
    let (cx, cy) = (now.cx, now.cy);
    if cx <= 0 || cy <= 0 {
        return;
    }
    let wr = window_rect(h);
    let mut pos = windowpos(h, 0, wr[0], wr[1], cx, cy, 0);
    let old = screen_rect(client);
    let mut p = NcCalcSize { r: [wr, wr, old], pos: &raw mut pos as usize };
    let std = std_insets(h);
    if let Some(w) = wnd(h) {
        w.nc_busy = true;
    }
    send(h, W_NCCALCSIZE, !first as usize, &raw mut p as usize);
    let Some(w) = wnd(h) else { return };
    w.nc_busy = false;
    let r = p.r[0];
    let got = [r[0] - wr[0], r[1] - wr[1], wr[2] - r[2], wr[3] - r[3]];
    if got == std {
        return;
    }
    if crate::tracing() {
        trace(format_args!("W32 NCCALCSIZE {h:#x}: frame insets {got:?}, the standard {std:?}"));
    }
    // A side the program left alone is as PM has it.
    let s = swps[c];
    let pm = [s.x, cy - s.y - s.cy, cx - s.x - s.cx, s.y];
    let at = [0, 1, 2, 3].map(|i| if got[i] == std[i] { pm[i] } else { got[i] });
    let (w, ht) = ((cx - at[0] - at[2]).max(0), (cy - at[1] - at[3]).max(0));
    let s = &mut swps[c];
    (s.x, s.y, s.cx, s.cy) = (at[0], at[3], w, ht);
    let s = *s;
    for o in swps.iter_mut().filter(|o| o.hwnd != 0 && o.hwnd != client) {
        let over = |a: i32, an: i32, b: i32, bn: i32| ((a + an).min(b + bn) - a.max(b)).max(0);
        if over(o.x, o.cx, s.x, s.cx) * 2 > o.cx && over(o.y, o.cy, s.y, s.cy) * 2 > o.cy {
            hide(o);
        }
    }
}

/// Give a top-level window made without a PM frame one, its style now
/// having a caption or a sizing border (SDL's and GLFW's windows that get
/// their decorations back): the client moves into it.
fn make_framed(h: u16) {
    let Some(w) = wnd(h).filter(|w| w.vsb.is_none() && w.hsb.is_none() && w.tid == tid()) else { return };
    let (client, old, parent, visible, topmost) = (w.client, w.frame, w.parent, w.style & WS_VISIBLE != 0, w.exstyle & WS_EX_TOPMOST != 0);
    let mut fcf = frame_flags(w.style, w.exstyle, parent != 0);
    let text = z(&crate::kern::to_pm(&w.text));
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(old, &mut swp) };
    let active = unsafe { WinQueryActiveWindow(HWND_DESKTOP) } == old;
    let focus = focus();
    let f = unsafe { WinCreateStdWindow(HWND_DESKTOP, 0, &mut fcf, core::ptr::null(), text.as_ptr(), 0, 0, 0, core::ptr::null_mut()) };
    if f == 0 {
        return;
    }
    let was = unsafe { WinSubclassWindow(f, pm_proc(std_frame_proc)) };
    STD_FRAME_PROC.store(was, core::sync::atomic::Ordering::Relaxed);
    w.frame = f;
    w.framed = true;
    w.nc = 0;
    w.ncx = None;
    unsafe {
        crate::pm::WinSetWindowBits(client, crate::pm::QWL_STYLE, 0, crate::pm::NOACTIVATE);
        WinSetParent(client, f, 0);
        WinSetOwner(client, f);
        WinSetWindowUShort(client, QWS_ID, FID_CLIENT as u16);
        if parent != 0 {
            WinSetOwner(f, wnd(top_level(parent)).map_or(0, |w| w.frame));
        }
        if old != client {
            WinDestroyWindow(old);
        }
        if topmost {
            Rs2WinSetTopmost(f, 1);
        }
        WinSetWindowPos(f, HWND_TOP, swp.x, swp.y, swp.cx, swp.cy, SWP_MOVE | SWP_SIZE | SWP_ZORDER | if visible { SWP_SHOW } else { 0 });
        if active {
            WinSetActiveWindow(HWND_DESKTOP, f);
            if focus == h {
                WinSetFocus(HWND_DESKTOP, client);
            }
        }
    }
}

/// DefWindowProc's WM_NCHITTEST: where a screen point is in a window
/// with a PM frame. (The client only is asked about the mouse; programs
/// ask for the rest themselves.)
fn nc_hit(h: u16, lp: usize) -> usize {
    let Some((f, client, style)) = wnd(h).filter(|w| w.framed && w.style & WS_CHILD == 0).map(|w| (w.frame, w.client, w.style)) else { return HTCLIENT };
    let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
    let inside = |r: [i32; 4]| x >= r[0] && x < r[2] && y >= r[1] && y < r[3];
    let (c, r) = (screen_rect(client), screen_rect(f));
    if inside(c) {
        return HTCLIENT;
    }
    if !inside(r) {
        return 0; // HTNOWHERE
    }
    let b = frame_insets(style & !WS_CAPTION | style & WS_DLGFRAME, 0, false).0.max(1);
    let near = |k: i32| [x < r[0] + k, y < r[1] + k, x >= r[2] - k, y >= r[3] - k];
    let e = near(b);
    if e.contains(&true) {
        if style & WS_THICKFRAME == 0 {
            return 18; // HTBORDER
        }
        let [left, top, right, bottom] = near(b + 12);
        return match (left, top, right, bottom) {
            (true, true, ..) => 13,
            (_, true, true, _) => 14,
            (true, .., true) => 16,
            (.., true, true) => 17,
            (true, ..) => 10,
            (_, _, true, _) => 11,
            (_, true, ..) => 12,
            _ => 15,
        };
    }
    if y >= c[1] {
        return 18;
    }
    let menu = unsafe { WinWindowFromID(f, FID_MENU) };
    if menu != 0 && inside(screen_rect(menu)) { 5 } else { HTCAPTION }
}

/// WM_GETMINMAXINFO: how small and how big a window may be sized with
/// the mouse (width, height; width, height).
fn track_limits(h: u16) -> [(i32, i32); 2] {
    let (sx, sy) = screen_size();
    let b = wnd(h).map_or(0, |w| frame_insets(w.style & !WS_CAPTION | w.style & WS_DLGFRAME, 0, false).0);
    // MINMAXINFO: ptReserved, ptMaxSize, ptMaxPosition, ptMinTrackSize,
    // ptMaxTrackSize.
    let (mx, my) = (sx + 2 * b, sy + 2 * b);
    let mut m: [i32; 10] = [0, 0, mx, my, -b, -b, system_metric(34), system_metric(35), mx, my];
    send(h, W_GETMINMAXINFO, 0, m.as_mut_ptr() as usize);
    let min = (m[6].max(1), m[7].max(1));
    [min, (m[8].max(min.0), m[9].max(min.1))]
}

/// Move or size a window with the mouse until the button is up (`edges`:
/// 1 left, 2 top, 4 right, 8 bottom; 0: move): a press on its PM title
/// bar or border, or WM_SYSCOMMAND's SC_MOVE and SC_SIZE from
/// WM_NCLBUTTONDOWN in those of the program's own. As in Windows' own
/// loop, messages go on meanwhile, WM_GETMINMAXINFO's limits hold, the
/// program sees each step before it is made (WM_MOVING, WM_SIZING) and
/// may change it, and the release is WM_EXITSIZEMOVE's, not seen as one.
fn track_frame(h: u16, edges: u32) {
    let Some(f) = wnd(h).map(|w| w.frame) else { return };
    if is_iconic(h) || is_zoomed(h) {
        return;
    }
    if unsafe { WinQueryCapture(HWND_DESKTOP) } != 0 {
        release_capture();
    }
    let mut start = PointL::default();
    if unsafe { Rs2WinStartDrag(f, &mut start) } == 0 {
        return;
    }
    let [min, max] = track_limits(h);
    send(h, W_ENTERSIZEMOVE, 0, 0);
    let from = window_screen_rect(h);
    let (mut now, mut last, mut quit) = (from, start, None);
    let mut outlined = false;
    while wnd(h).is_some() {
        let mut p = PointL::default();
        let state = unsafe { Rs2WinDragPoint(f, &mut p) };
        if state == 0 {
            break;
        }
        if (p.x, p.y) != (last.x, last.y) {
            last = p;
            // (PM's y goes up.)
            let mut r = stepped(from, edges, p.x - start.x, start.y - p.y, min, max);
            // WMSZ_LEFT 1, _RIGHT 2, _TOP 3 (and 4, 5), _BOTTOM 6 (7, 8).
            let side = if edges & 1 != 0 { 1 } else if edges & 4 != 0 { 2 } else { 0 } + if edges & 2 != 0 { 3 } else if edges & 8 != 0 { 6 } else { 0 };
            // (Windows 3.x has neither.)
            if crate::kern::host().is_none() {
                send(h, if edges == 0 { W_MOVING } else { W_SIZING }, side, r.as_mut_ptr() as usize);
            }
            if r != now && wnd(h).is_some() {
                now = r;
                let sy = screen_size().1;
                let o = RectL { l: r[0], b: sy - r[3], r: r[2], t: sy - r[1] };
                outlined = unsafe { Rs2WinDragOutline(&o) } != 0;
                if !outlined {
                    place_dragged(h, r, edges);
                }
            }
        }
        if state == 2 {
            break;
        }
        match get_message(0, 0, 0, Some(1)) {
            Some(m) if m.msg == W_QUIT as u32 => {
                quit = Some(m.wp);
                break;
            }
            Some(m) => {
                dispatch(&m, false);
            }
            None => {
                crate::kern::wait(|| unsafe { os2::DosSleep(5) });
            }
        }
    }
    unsafe { Rs2WinStartDrag(f, core::ptr::null_mut()) };
    if outlined {
        unsafe { Rs2WinDragOutline(core::ptr::null()) };
        place_dragged(h, now, edges);
    }
    if wnd(h).is_some() {
        send(h, W_EXITSIZEMOVE, 0, 0);
    }
    if let Some(code) = quit {
        crate::user32::PostQuitMessage(code as i32);
    }
}

/// A rectangle moved by (dx, dy), or with some edges moved as far as the
/// limits let them.
fn stepped(from: [i32; 4], edges: u32, dx: i32, dy: i32, min: (i32, i32), max: (i32, i32)) -> [i32; 4] {
    let [mut l, mut t, mut r, mut b] = from;
    if edges == 0 {
        return [l + dx, t + dy, r + dx, b + dy];
    }
    if edges & 1 != 0 {
        l = r - (r - l - dx).clamp(min.0, max.0);
    } else if edges & 4 != 0 {
        r = l + (r - l + dx).clamp(min.0, max.0);
    }
    if edges & 2 != 0 {
        t = b - (b - t - dy).clamp(min.1, max.1);
    } else if edges & 8 != 0 {
        b = t + (b - t + dy).clamp(min.1, max.1);
    }
    [l, t, r, b]
}

/// Put a window being moved (`edges` 0) or sized at a rectangle of the
/// screen, telling it as SetWindowPos does.
fn place_dragged(h: u16, r: [i32; 4], edges: u32) {
    let Some((child, parent)) = wnd(h).map(|w| (w.style & WS_CHILD != 0, w.parent)) else { return };
    let (x, y) = if child { to_client(parent, r[0], r[1]) } else { (r[0], r[1]) };
    let same = edges == 0 && { let w = window_screen_rect(h); (w[2] - w[0], w[3] - w[1]) == (r[2] - r[0], r[3] - r[1]) };
    // SWP_NOZORDER, SWP_NOACTIVATE, SWP_NOSIZE.
    set_window_pos(h, 0, x, y, r[2] - r[0], r[3] - r[1], 0x14 | same as u32);
}

/// Put a plain window without a non-client area into a `Win32Frame` of
/// its own, in its place.
pub fn give_frame(h: u16) {
    let Some(w) = wnd(h) else { return };
    let (pm, child, popup, visible, id, parent) = (w.client, w.style & WS_CHILD != 0, w.style & WS_POPUP != 0, w.style & WS_VISIBLE != 0, w.id, w.parent);
    let pm_parent = unsafe { WinQueryWindow(pm, QW_PARENT) };
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(pm, &mut swp) };
    let siblings = if !child || w.style & W_CLIPSIBLINGS != 0 { WS_CLIPSIBLINGS } else { 0 };
    let vis = if visible { crate::pm::WS_VISIBLE } else { 0 };
    let f = unsafe { WinCreateWindow(pm_parent, b"Win32Frame\0".as_ptr(), b"\0".as_ptr(), crate::pm::WS_CLIPCHILDREN | siblings | vis, swp.x, swp.y, swp.cx, swp.cy, pm_parent, pm, id as u32, core::ptr::null(), core::ptr::null()) };
    if f == 0 {
        return;
    }
    w.frame = f;
    unsafe {
        WinSetParent(pm, f, 0);
        WinSetWindowPos(pm, HWND_TOP, 0, 0, swp.cx, swp.cy, SWP_MOVE | SWP_SIZE | SWP_SHOW);
    }
    if !child {
        if parent != 0 {
            let of = wnd(top_level(parent)).map_or(0, |w| w.frame);
            unsafe { WinSetOwner(f, of) };
        }
        if popup {
            unsafe { crate::pm::WinSetWindowBits(f, crate::pm::QWL_STYLE, crate::pm::NOACTIVATE, crate::pm::NOACTIVATE) };
        }
    }
}

/// GetWindowDC: a DC on the whole of a plain window (its `Win32Frame`,
/// the client clipped out); a PM frame's client otherwise.
pub fn get_window_dc(h: u16) -> u16 {
    let Some(pm) = wnd(h).map(|w| if w.framed { w.client } else { w.frame }) else { return get_dc(h) };
    let hps = unsafe { WinGetPS(pm) };
    gdi::new_dc(hps, pm, client_height(pm), gdi::DcKind::Window)
}

/// Position the client and the scroll bars of a plain window with a
/// non-client area in its `Win32Frame`.
pub fn layout_frame(h: u16) {
    let Some(w) = wnd(h) else { return };
    if w.framed || w.frame == w.client {
        return;
    }
    let (f, c, nc) = (w.frame, w.client, w.nc);
    let vs = w.vsb.as_ref().filter(|b| b.shown).map(|b| b.pm);
    let hs = w.hsb.as_ref().filter(|b| b.shown).map(|b| b.pm);
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(f, &mut r) };
    let bd = plain_border(nc);
    let q = |v| unsafe { WinQuerySysValue(HWND_DESKTOP, v) };
    let (l, t, rr, b) = (bd, bd + caption_height(nc), bd, bd);
    let (sw, sh) = (q(SV_CXVSCROLL), q(SV_CYHSCROLL));
    let ex = w.ncx.unwrap_or([0; 4]);
    let mut inner = RectL { l: r.l + l, b: r.b + b, r: r.r - rr, t: r.t - t };
    let ov = (l > 0) as i32;
    if let Some(v) = vs {
        let bottom = if hs.is_some() { inner.b + sh - ov } else { inner.b - ov };
        unsafe { WinSetWindowPos(v, HWND_TOP, inner.r - sw + ov, bottom, sw, inner.t + ov - bottom, SWP_MOVE | SWP_SIZE | SWP_SHOW) };
        inner.r -= sw - ov;
    }
    if let Some(hb) = hs {
        unsafe { WinSetWindowPos(hb, HWND_TOP, inner.l - ov, inner.b - ov, inner.r - inner.l + ov * 2 - ov * vs.is_some() as i32, sh, SWP_MOVE | SWP_SIZE | SWP_SHOW) };
        inner.b += sh - ov;
    }
    // The program's own non-client parts, inside the scroll bars.
    inner = RectL { l: inner.l + ex[0], b: inner.b + ex[3], r: inner.r - ex[2], t: inner.t - ex[1] };
    unsafe { WinSetWindowPos(c, HWND_TOP, inner.l, inner.b, (inner.r - inner.l).max(0), (inner.t - inner.b).max(0), SWP_MOVE | SWP_SIZE) };
}

/// PM's frame procedure, which the frames of Windows windows are
/// subclassed from.
static STD_FRAME_PROC: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The frames of Windows windows: their activation is the window's
/// (WM_ACTIVATE); the program's own system menu items are WM_SYSCOMMAND.
extern "C" fn std_frame_proc(pmh: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let old = STD_FRAME_PROC.load(core::sync::atomic::Ordering::Relaxed);
    // An MDI child's title bar buttons: Windows' WM_SYSCOMMAND to the
    // child (DefMDIChildProc maximizes it the MDI way).
    if msg == WM_SYSCOMMAND {
        if let Some(h) = by_frame(pmh).filter(|w| w.created && w.style & WS_CHILD != 0).map(|w| w.hwnd) {
            if crate::mdi::pm_syscommand(h, mp1 & 0xffff) {
                return 0;
            }
        }
    }
    if msg == WM_SYSCOMMAND && mp1 & 0xffff < 0x8000 {
        if let Some(h) = by_frame(pmh).filter(|w| w.created).map(|w| w.hwnd) {
            let q = QMsg { hwnd: pmh, msg, mp1, mp2, ..Default::default() };
            return (send_inflight(h, W_SYSCOMMAND, (mp1 & 0xffff) as usize, 0, q)) as u32;
        }
    }
    // PM's title bar or sizing border pressed (TF_LEFT 1, TF_TOP 2,
    // TF_RIGHT 4, TF_BOTTOM 8, all of them to move).
    if msg == WM_TRACKFRAME {
        if let Some(h) = by_frame(pmh).filter(|w| w.created && !w.destroying).map(|w| w.hwnd) {
            // TF_SETPOINTERPOS: the keyboard (Move and Size of the system
            // menu), PM's own loop.
            if mp1 & 0x10 != 0 {
                send(h, W_ENTERSIZEMOVE, 0, 0);
                let r = call_pm_proc(old, pmh, msg, mp1, mp2);
                if wnd(h).is_some() {
                    send(h, W_EXITSIZEMOVE, 0, 0);
                }
                return r;
            }
            let tf = mp1 & 0xf;
            track_frame(h, if tf == 0xf { 0 } else { tf });
            return 1;
        }
    }
    let r = call_pm_proc(old, pmh, msg, mp1, mp2);
    // TRACKINFO's ptlMinTrackSize and ptlMaxTrackSize.
    if msg == WM_QUERYTRACKINFO && r != 0 && mp2 != 0 {
        if let Some(h) = by_frame(pmh).filter(|w| w.created && !w.destroying).map(|w| w.hwnd).filter(|&h| !is_iconic(h)) {
            let [min, max] = track_limits(h);
            unsafe { ((mp2 as usize + 56) as *mut [i32; 4]).write_unaligned([min.0, min.1, max.0, max.1]) };
        }
    }
    if msg == WM_FORMATFRAME && mp1 != 0 {
        if let Some(h) = by_frame(pmh).filter(|w| w.created && !w.destroying && w.style & WS_CHILD == 0).map(|w| w.hwnd) {
            nc_format(pmh, h, unsafe { core::slice::from_raw_parts_mut(mp1 as usize as *mut Swp, r as usize) });
        }
    }
    if msg == WM_ACTIVATE {
        if let Some(h) = by_frame(pmh).filter(|w| w.created && w.frame != w.client).map(|w| w.hwnd) {
            let q = QMsg { hwnd: pmh, msg, mp1, mp2, ..Default::default() };
            activate(h, mp1 & 0xffff != 0, mp2, q);
        }
    }
    r
}

/// WM_NCACTIVATE and WM_ACTIVATE (wParam WA_ACTIVE or WA_INACTIVE, the
/// window minimized in the high word; lParam the other window).
fn activate(h: u16, active: bool, other_pm: u32, q: QMsg) {
    if crate::mdi::frame_activated(h) {
        return;
    }
    let other = hwnd_of(other_pm) as u32;
    let top = wnd(h).is_some_and(|w| w.style & WS_CHILD == 0);
    if active && top {
        activate_app(true);
    }
    // A child window has only its title drawn, never WM_ACTIVATE; being
    // destroyed, it hears no more (Access has freed a report's data).
    if !top && wnd(h).is_none_or(|w| w.destroying) {
        return;
    }
    send(h, W_NCACTIVATE, active as usize, 0);
    if !top {
        return;
    }
    let min = if is_iconic(h) { 0x1_0000 } else { 0 };
    send_inflight(h, W_ACTIVATE, (active as u32 | min) as usize, other as usize, q);
    crate::mdi::top_activated(h, active);
    if !active {
        activate_app(false);
    }
    if active && crate::bitmap::display_bits() == 8 {
        send(h, W_QUERYNEWPALETTE, 0, 0);
    }
}

/// WM_ACTIVATEAPP to this thread's top-level windows when the active
/// window becomes one of them, or another thread's (PM has changed the
/// active window before it sends WM_ACTIVATE). Excel sets the focus, so
/// edits cells, only between the two.
fn activate_app(active: bool) {
    let t = tid();
    if active == u().active_threads.contains(&t) {
        return;
    }
    let a = unsafe { WinQueryActiveWindow(HWND_DESKTOP) };
    let (other, pid) = if a != 0 { crate::foreign::owner(a) } else { (0, 0) };
    if active {
        u().active_threads.push(t);
    } else {
        if pid == crate::foreign::this_pid() && (other == t || crate::kern::one_queue()) {
            return;
        }
        u().active_threads.retain(|&x| x != t);
        u().was_active = other;
    }
    if crate::tracing() {
        crate::trace(format_args!("W32 WM_ACTIVATEAPP {active} (thread {t}, active PM {a:#x} of {pid}/{other})"));
    }
    // The thread that loses the activation, or gets it.
    let lp = if active { u().was_active } else { other };
    for h in top_levels() {
        if wnd(h).is_some_and(|w| w.created && w.tid == t) {
            send(h, W_ACTIVATEAPP, active as usize, lp as usize);
        }
    }
}

/// PM's WM_REALIZEPALETTE: WM_PALETTECHANGED to every top-level window.
fn palette_changed(frame: u32) {
    let from = by_frame(frame).map_or(0, |w| w.hwnd);
    for h in top_levels() {
        if wnd(h).is_some_and(|w| w.created) {
            send(h, W_PALETTECHANGED, from as usize, 0);
        }
    }
}

/// The PM procedure of `Win32Frame`: the border of a plain window and
/// the corner between its scroll bars.
extern "C" fn frame_proc(pmh: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    match msg {
        // The focus given to the frame goes to its client, as PM's frame
        // does (activating a bordered pop-up such as Office's balloon put
        // it on the frame, and the window never had WM_SETFOCUS).
        WM_SETFOCUS if mp2 & 0xffff != 0 => {
            let c = wnd(hwnd_of(pmh)).map_or(0, |w| w.client);
            if c != 0 && c != pmh {
                unsafe { WinSetFocus(HWND_DESKTOP, c) };
            }
            0
        }
        WM_SIZE => {
            let h = hwnd_of(pmh);
            if h != 0 {
                layout_frame(h);
            }
            0
        }
        WM_PAINT => {
            let h = hwnd_of(pmh);
            let hps = unsafe { WinBeginPaint(pmh, 0, core::ptr::null_mut()) };
            unsafe { GpiCreateLogColorTable(hps, 0, LCOLF_RGB, 0, 0, core::ptr::null()) };
            let mut r = RectL::default();
            unsafe { WinQueryWindowRect(pmh, &mut r) };
            let nc = wnd(h).map_or(0, |w| w.nc);
            let l = plain_border(nc);
            let face = gdi::rgb(gdi::sys_color(gdi::COLOR_BTNFACE));
            let shadow = gdi::rgb(gdi::sys_color(gdi::COLOR_BTNSHADOW));
            let light = gdi::rgb(gdi::sys_color(gdi::COLOR_BTNHIGHLIGHT));
            unsafe {
                let mut o = r;
                // WS_EX_CLIENTEDGE: a sunken edge (shadow above and left,
                // highlight below and right; then black and face).
                if nc & 0x8000_0000 != 0 {
                    WinFillRect(hps, &o, light);
                    WinFillRect(hps, &RectL { l: o.l, b: o.b + 1, r: o.r - 1, t: o.t }, shadow);
                    o = RectL { l: o.l + 1, b: o.b + 1, r: o.r - 1, t: o.t - 1 };
                    WinFillRect(hps, &o, face);
                    WinFillRect(hps, &RectL { l: o.l, b: o.b + 1, r: o.r - 1, t: o.t }, 0);
                    o = RectL { l: o.l + 1, b: o.b + 1, r: o.r - 1, t: o.t - 1 };
                }
                let b = l - if nc & 0x8000_0000 != 0 { 2 } else { 0 };
                if b > 0 {
                    WinFillRect(hps, &o, 0);
                    if b > 1 {
                        WinFillRect(hps, &RectL { l: o.l + 1, b: o.b + 1, r: o.r - 1, t: o.t - 1 }, face);
                    }
                }
                let cap = caption_height(nc);
                if cap > 0 {
                    let active = h != 0 && (focus() == h || is_child(h, focus()));
                    let (bg, fg) = if active { (gdi::sys_color(2), gdi::sys_color(9)) } else { (gdi::sys_color(3), gdi::sys_color(19)) };
                    let mut cr = RectL { l: r.l + l, b: r.t - l - cap, r: r.r - l, t: r.t - l };
                    WinFillRect(hps, &cr, gdi::rgb(bg));
                    cr.b += 1;
                    let t = crate::kern::to_pm(&caption_text(h));
                    WinDrawText(hps, t.len() as i32, t.as_ptr(), &mut cr, gdi::rgb(fg), 0, 0x0100 | 0x0400);
                }
                let both = wnd(h).is_some_and(|w| w.vsb.as_ref().is_some_and(|b| b.shown) && w.hsb.as_ref().is_some_and(|b| b.shown));
                if both {
                    let q = |v| WinQuerySysValue(HWND_DESKTOP, v);
                    let ov = (l > 0) as i32;
                    let sq = RectL { l: r.r - l - q(SV_CXVSCROLL) + ov, b: r.b + l, r: r.r - l, t: r.b + l + q(SV_CYHSCROLL) - ov };
                    WinFillRect(hps, &sq, face);
                }
                let custom = wnd(h).is_some_and(|w| w.ncx.is_some());
                if custom {
                    // What the program's WM_NCPAINT leaves.
                    let b = l;
                    WinFillRect(hps, &RectL { l: r.l + b, b: r.b + b, r: r.r - b, t: r.t - b - caption_height(nc) }, face);
                }
                WinEndPaint(hps);
                if custom && wnd(h).is_some_and(|w| w.created) {
                    send(h, W_NCPAINT, 1, 0);
                }
            }
            0
        }
        _ => unsafe { WinDefWindowProc(pmh, msg, mp1, mp2) },
    }
}

// ---- Geometry ----

/// The client area's top-left corner in its parent's (or the screen's)
/// y-down coordinates, as an lParam.
fn client_origin(h: u16) -> u32 {
    let Some((client, child, parent)) = wnd(h).map(|w| (w.client, w.style & WS_CHILD != 0, w.parent)) else { return 0 };
    let (to, ph) = match wnd(parent).filter(|_| child) {
        Some(p) => (p.client, client_height(p.client)),
        None => (HWND_DESKTOP, screen_size().1),
    };
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(client, &mut r) };
    let mut pt = PointL { x: 0, y: r.t };
    unsafe { WinMapWindowPoints(client, to, &mut pt, 1) };
    ((ph - pt.y) as u32) << 16 | pt.x as u32 & 0xffff
}

/// A PM window's rectangle in y-down screen coordinates.
pub fn screen_rect(pm: u32) -> [i32; 4] {
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(pm, &mut r) };
    let mut pts = [PointL { x: r.l, y: r.b }, PointL { x: r.r, y: r.t }];
    unsafe { WinMapWindowPoints(pm, HWND_DESKTOP, pts.as_mut_ptr(), 2) };
    let sy = screen_size().1;
    [pts[0].x, sy - pts[1].y, pts[1].x, sy - pts[0].y]
}

/// A window's rectangle on the screen (GetWindowRect).
pub fn window_screen_rect(h: u16) -> [i32; 4] {
    wnd(h).map_or([0; 4], |w| screen_rect(w.frame))
}

/// A window's rectangle in its parent's client coordinates (the screen's
/// for top-level windows).
pub fn window_rect(h: u16) -> [i32; 4] {
    let Some((f, child, parent)) = wnd(h).map(|w| (w.frame, w.style & WS_CHILD != 0, w.parent)) else { return [0; 4] };
    let r = screen_rect(f);
    if !child {
        return r;
    }
    let a = to_client(parent, r[0], r[1]);
    let b = to_client(parent, r[2], r[3]);
    [a.0, a.1, b.0, b.1]
}

/// A point in a window's client coordinates to the screen's.
pub fn to_screen(h: u16, x: i32, y: i32) -> (i32, i32) {
    let Some(c) = wnd(h).map(|w| w.client) else { return (x, y) };
    let ch = client_height(c);
    let sy = screen_size().1;
    let mut pt = PointL { x, y: ch - 1 - y };
    unsafe { WinMapWindowPoints(c, HWND_DESKTOP, &mut pt, 1) };
    (pt.x, sy - 1 - pt.y)
}

/// A screen point in a window's client coordinates.
pub fn to_client(h: u16, x: i32, y: i32) -> (i32, i32) {
    let Some(c) = wnd(h).map(|w| w.client) else { return (x, y) };
    let ch = client_height(c);
    let sy = screen_size().1;
    let mut pt = PointL { x, y: sy - 1 - y };
    unsafe { WinMapWindowPoints(HWND_DESKTOP, c, &mut pt, 1) };
    (pt.x, ch - 1 - pt.y)
}

/// The first visible, enabled sibling below a child window in the Z order
/// at a screen point.
fn sibling_below(h: u16, sx: i32, sy: i32) -> Option<u16> {
    if !wnd(h).is_some_and(|w| w.style & WS_CHILD != 0) {
        return None;
    }
    let mut s = get_window(h, 2);
    for _ in 0..256 {
        if s == 0 {
            return None;
        }
        let ok = wnd(s).is_some_and(|w| w.style & WS_DISABLED == 0 && unsafe { WinIsWindowVisible(w.frame) } != 0);
        let r = window_screen_rect(s);
        if ok && sx >= r[0] && sx < r[2] && sy >= r[1] && sy < r[3] {
            return Some(s);
        }
        s = get_window(s, 2);
    }
    None
}

/// The window under a transparent top-level window at a screen point:
/// the deepest one there in the next top-level window below it (VCL's
/// hint windows answer HTTRANSPARENT, and a click on the Object
/// Inspector's value hint is the Inspector's).
fn top_level_below(h: u16, sx: i32, sy: i32) -> Option<u16> {
    let f = wnd(h).filter(|w| w.style & WS_CHILD == 0).map(|w| w.frame)?;
    let py = screen_size().1 - 1 - sy;
    let mut p = unsafe { WinQueryWindow(f, 0) }; // QW_NEXT: the next lower
    for _ in 0..256 {
        if p == 0 {
            return None;
        }
        if unsafe { WinIsWindowVisible(p) } != 0 {
            let mut r = RectL::default();
            unsafe { WinQueryWindowRect(p, &mut r) };
            let mut pt = PointL { x: sx, y: py };
            unsafe { WinMapWindowPoints(HWND_DESKTOP, p, &mut pt, 1) };
            if pt.x >= r.l && pt.x < r.r && pt.y >= r.b && pt.y < r.t {
                let at = unsafe { WinWindowFromPoint(p, &pt, 1) };
                let w = hwnd_above(if at != 0 { at } else { p });
                return (w != 0 && wnd(w).is_some_and(|w| w.style & WS_DISABLED == 0)).then_some(w);
            }
        }
        p = unsafe { WinQueryWindow(p, 0) };
    }
    None
}

/// The innermost visible, enabled child of `h` at a screen point (the
/// topmost at each level), else `h`.
fn deepest_at(h: u16, sx: i32, sy: i32) -> u16 {
    let mut h = h;
    for _ in 0..64 {
        // A child shows only in its parent's client area.
        let (x, y) = to_client(h, sx, sy);
        let (cx, cy) = client_size(h);
        if x < 0 || y < 0 || x >= cx || y >= cy {
            return h;
        }
        let mut s = get_window(h, 5); // GW_CHILD
        while s != 0 {
            let ok = wnd(s).is_some_and(|w| w.style & (WS_DISABLED | WS_VISIBLE) == WS_VISIBLE);
            let r = window_screen_rect(s);
            if ok && sx >= r[0] && sx < r[2] && sy >= r[1] && sy < r[3] {
                break;
            }
            s = get_window(s, 2);
        }
        if s == 0 {
            return h;
        }
        h = s;
    }
    h
}

/// The window a mouse message goes to: `h`, or the first window under it
/// or parent of it that does not answer WM_NCHITTEST with HTTRANSPARENT
/// (-1); `lp` in that window's client coordinates, and its answer.
fn hit_target(h: u16, lp: usize) -> (u16, usize, i32) {
    let (sx, sy) = to_screen(h, lp as i16 as i32, (lp >> 16) as i16 as i32);
    let mut t = enabled_ancestor(h).unwrap_or(h);
    let mut hit = HTCLIENT as i32;
    for _ in 0..16 {
        let at = (sy as u16 as u32) << 16 | sx as u16 as u32;
        hit = send(t, W_NCHITTEST, 0, at as usize) as i32;
        if hit != -1 {
            break;
        }
        // HTTRANSPARENT: the window under it there, a sibling lower in
        // the Z order (BWCC's group panels lie over the controls they
        // hold: Resource Workshop's list boxes), else its parent.
        if let Some(b) = sibling_below(t, sx, sy).map(|b| deepest_at(b, sx, sy)).or_else(|| top_level_below(t, sx, sy)) {
            t = b;
            continue;
        }
        match wnd(t).filter(|w| w.style & WS_CHILD != 0).map(|w| w.parent) {
            Some(p) if p != 0 => t = p,
            _ => break,
        }
    }
    if t == h {
        return (h, (lp as u32) as usize, hit);
    }
    let (x, y) = to_client(t, sx, sy);
    (t, ((y as u16 as u32) << 16 | x as u16 as u32) as usize, hit)
}

/// WM_PARENTNOTIFY for a button pressed in a child window: each parent up
/// the chain hears of it, unless the child has WS_EX_NOPARENTNOTIFY.
fn parent_notify_click(h: u16, m: u16, lp: usize) {
    let (sx, sy) = to_screen(h, lp as i16 as i32, (lp >> 16) as i16 as i32);
    let mut c = h;
    for _ in 0..16 {
        let Some((style, ex, parent)) = wnd(c).map(|w| (w.style, w.exstyle, w.parent)) else { break };
        if style & WS_CHILD == 0 || ex & WS_EX_NOPARENTNOTIFY != 0 || parent == 0 {
            break;
        }
        let (x, y) = to_client(parent, sx, sy);
        send(parent, W_PARENTNOTIFY, m as usize, ((y as u16 as u32) << 16 | x as u16 as u32) as usize);
        c = parent;
    }
}

/// IsWindowVisible: WS_VISIBLE on the window and every parent, as
/// Windows has it; a window being shown is visible to its WM_SIZE (PM
/// sizes a frame before it shows it).
pub fn is_visible(h: u16) -> bool {
    let mut h = h;
    for _ in 0..64 {
        let Some((style, parent)) = wnd(h).map(|w| (w.style, w.parent)) else {
            // Another process's window (a child's parent may be one): PM
            // knows whether it and its parents show.
            return crate::foreign::pm(h as u32).is_some_and(|p| unsafe { WinIsWindowVisible(p) } != 0);
        };
        if style & WS_VISIBLE == 0 {
            return false;
        }
        if style & WS_CHILD == 0 || parent == 0 {
            return true;
        }
        h = parent;
    }
    true
}

pub fn is_iconic(h: u16) -> bool {
    frame_state(h) & SWP_MINIMIZE != 0
}

pub fn is_zoomed(h: u16) -> bool {
    frame_state(h) & SWP_MAXIMIZE != 0
}

fn frame_state(h: u16) -> u32 {
    let Some(f) = wnd(h).map(|w| w.frame) else { return 0 };
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(f, &mut swp) };
    swp.fl
}

/// WM_SIZE and WM_MOVE with the window's present size and place.
fn send_size_move(h: u16) {
    let Some(w) = wnd(h) else { return };
    w.need_size = false;
    let (cw, ch) = client_size(h);
    // SIZE_MAXIMIZED 2, SIZE_MINIMIZED 1, else SIZE_RESTORED.
    let kind = if is_zoomed(h) { 2 } else if is_iconic(h) { 1 } else { 0 };
    send(h, W_SIZE, kind, ((ch as u32) << 16 | cw as u32 & 0xffff) as usize);
    let o = client_origin(h);
    if let Some(w) = wnd(h) {
        w.moved_to = Some(o);
    }
    send(h, W_MOVE, 0, o as usize);
}

/// Whether the startup show state (STARTUPINFO's wShowWindow) has been
/// used: as on Windows, the first plain show of a top-level window with
/// a caption takes it instead.
static STARTUP_SHOWN: Global<bool> = Global::new(false);

pub fn show_window(h: u16, cmd: u32) -> bool {
    show_window_(h, cmd, true, 0)
}

/// ShowWindow; `notify`: send WM_WINDOWPOSCHANGING and CHANGED (not when
/// SetWindowPos, which sends its own, shows or hides the window).
pub fn show_window_(h: u16, cmd: u32, notify: bool, quiet: u32) -> bool {
    if crate::tracing() {
        trace(format_args!("W32 ShowWindow {h:#x} {cmd}"));
    }
    let Some((f, child, framed, caption)) = wnd(h).map(|w| (w.frame, w.style & WS_CHILD != 0, w.framed, w.style & 0x00C0_0000 == 0x00C0_0000)) else { return false };
    // SW_SHOWDEFAULT is the starter's state, else SW_SHOWNORMAL; so is
    // the first SW_SHOW or SW_SHOWNORMAL of a captioned main window.
    let cmd = if cmd == 10 || (!child && caption && (cmd == 1 || cmd == 5) && !*STARTUP_SHOWN.get()) {
        let first = !core::mem::replace(STARTUP_SHOWN.get(), true);
        match crate::kern::startup_show().filter(|_| first || cmd == 10) {
            Some(s) if s != 10 => s,
            _ if cmd == 10 => 1,
            _ => cmd,
        }
    } else {
        cmd
    };
    let was = wnd(h).is_some_and(|w| w.style & WS_VISIBLE != 0);
    let mut fl = match cmd {
        0 => SWP_HIDE,
        2 | 6 | 7 | 11 => SWP_SHOW | SWP_MINIMIZE,
        3 => SWP_SHOW | SWP_MAXIMIZE | SWP_ACTIVATE | SWP_ZORDER,
        4 | 8 => SWP_SHOW,
        9 => SWP_SHOW | SWP_RESTORE | SWP_ACTIVATE | SWP_ZORDER,
        _ => SWP_SHOW | SWP_ACTIVATE | SWP_ZORDER,
    };
    // A top-level window without a PM frame (a pop-up) that an
    // activating show brings up takes the focus, as Windows activates it
    // (Office's question balloon: its WM_SETFOCUS passes the focus to the
    // question box). WS_EX_NOACTIVATE windows do not.
    let popup_focus = !framed
        && !child
        && fl & SWP_ACTIVATE != 0
        && wnd(h).is_some_and(|w| w.exstyle & 0x0800_0000 == 0 && w.style & WS_DISABLED == 0);
    if !framed {
        fl &= !(SWP_ACTIVATE | SWP_MINIMIZE | SWP_MAXIMIZE | SWP_RESTORE);
        if child {
            fl &= !SWP_ZORDER;
        } else if fl & SWP_SHOW != 0 {
            fl |= SWP_ZORDER;
        }
    }
    if cmd != 0 && !was {
        send(h, W_SHOWWINDOW, 1, 0);
    } else if cmd == 0 && was {
        send(h, W_SHOWWINDOW, 0, 0);
    }
    if let Some(w) = wnd(h) {
        if cmd == 0 {
            w.style &= !WS_VISIBLE;
        } else {
            w.style |= WS_VISIBLE;
        }
    }
    // As Windows' ShowWindow does through SetWindowPos: the window is
    // told before and after (Word lays out its main window on
    // WM_WINDOWPOSCHANGED): SWP_SHOWWINDOW 0x40 or SWP_HIDEWINDOW 0x80,
    // SWP_NOSIZE | SWP_NOMOVE 3 unless minimized, maximized or restored
    // (then SWP_FRAMECHANGED 0x20), SWP_NOZORDER 4 and SWP_NOACTIVATE
    // 0x10 when neither is done.
    let resize = fl & (SWP_MINIMIZE | SWP_MAXIMIZE | SWP_RESTORE) != 0;
    let wfl = if cmd == 0 { 0x80 } else { 0x40 }
        | if resize { 0x20 } else { 3 }
        | if fl & SWP_ZORDER == 0 { 4 } else { 0 }
        | if fl & SWP_ACTIVATE == 0 { 0x10 } else { 0 };
    let changes = notify && (cmd == 0 && was || cmd != 0 && !was || resize);
    if changes {
        let r = window_rect(h);
        let said = pos_changing(h, 0, r[0], r[1], r[2] - r[0], r[3] - r[1], wfl | 3);
        // It may take the showing out (a tooltip without a tip).
        if cmd != 0 && !was && said.is_some_and(|s| s.4 & 0x40 == 0) {
            if let Some(w) = wnd(h) {
                w.style &= !WS_VISIBLE;
            }
            return was;
        }
    }
    // A modal dialog hidden before its owner is enabled again (FrontPage):
    // PM passes the activation to enabled windows only, so to another
    // program or to none. It goes to the owner.
    if cmd == 0 && !child && unsafe { WinQueryActiveWindow(HWND_DESKTOP) } == f {
        let owner = wnd(h).map_or(0, |w| w.parent);
        if let Some(o) = wnd(owner).filter(|o| o.style & (WS_CHILD | WS_VISIBLE | WS_DISABLED) == WS_VISIBLE | WS_DISABLED) {
            unsafe { WinSetActiveWindow(HWND_DESKTOP, o.frame) };
        }
    }
    unsafe { WinSetWindowPos(f, HWND_TOP, 0, 0, 0, 0, fl | quiet) };
    if cmd != 0 && wnd(h).is_some_and(|w| w.need_size) {
        send_size_move(h);
    }
    if changes {
        pos_changed(h, 0, wfl);
    }
    if (fl & SWP_ACTIVATE != 0 || popup_focus) && !is_child(h, focus()) {
        if let Some(c) = wnd(h).map(|w| w.client) {
            unsafe { WinSetFocus(HWND_DESKTOP, c) };
        }
    }
    was
}

/// Move and size a window (Windows coordinates: the parent's client
/// area, or the screen).
pub fn move_window(h: u16, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> bool {
    if crate::tracing() { crate::trace(format_args!("W32 MoveWindow {h:#x} {x},{y} {cx}x{cy} fl {fl:#x}")); }
    let Some((f, parent)) = wnd(h).map(|w| (w.frame, w.parent)) else { return false };
    let child = is_child_style(h);
    let ph = wnd(parent).filter(|_| child).map_or(screen_size().1, |p| client_height(p.client));
    let (mut cx, mut cy) = (cx.max(0), cy.max(0));
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(f, &mut swp) };
    if fl & SWP_SIZE == 0 {
        cx = swp.cx;
        cy = swp.cy;
    }
    // Sized without moving: Windows keeps the top-left corner where it
    // is, PM the bottom-left.
    let (fl, x, py) = if fl & (SWP_SIZE | SWP_MOVE) == SWP_SIZE && cy != swp.cy {
        (fl | SWP_MOVE, swp.x, swp.y + swp.cy - cy)
    } else {
        (fl, x, ph - y - cy)
    };
    let ok = unsafe { WinSetWindowPos(f, HWND_TOP, x, py, cx, cy, fl) != 0 };
    if fl & SWP_SIZE != 0 {
        layout_frame(h);
    }
    ok
}

/// SetWindowPos(hwnd, after, x, y, cx, cy, flags): SWP_NOSIZE 1,
/// SWP_NOMOVE 2, SWP_NOZORDER 4, SWP_NOACTIVATE 0x10, SWP_FRAMECHANGED
/// 0x20, SWP_SHOWWINDOW 0x40, SWP_HIDEWINDOW 0x80.
pub fn set_window_pos(h: u16, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> bool {
    if crate::tracing() { crate::trace(format_args!("W32 SetWindowPos {h:#x} {x},{y} {cx}x{cy} fl {fl:#x}")); }
    // WM_WINDOWPOSCHANGING: the program may change the position, the
    // size or the flags (VCL applies its size constraints and OnCanResize
    // there); WM_WINDOWPOSCHANGED afterwards.
    let Some((x, y, cx, cy, fl)) = pos_changing(h, after, x, y, cx, cy, fl) else { return wnd(h).is_some() };
    let ok = set_window_pos_(h, after, x, y, cx, cy, fl);
    // A child window is not activated (SWP_NOACTIVATE, SWP_HIDEWINDOW):
    // it is told, and activates itself. Excel makes the sheet of a
    // workbook it opened the active one so.
    if fl & 0x90 == 0 && is_child_style(h) {
        send(h, W_CHILDACTIVATE, 0, 0);
    }
    pos_changed(h, after, fl);
    ok
}

fn windowpos(h: u16, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> WindowPos {
    WindowPos { hwnd: h as usize, after: crate::handle(after), x, y, cx, cy, fl }
}

/// Send WM_WINDOWPOSCHANGING for a move/size (the fields SWP_NOMOVE or
/// SWP_NOSIZE leave are the window's own): what the program left, or None
/// if nothing is left to do.
pub fn pos_changing(h: u16, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> Option<(i32, i32, i32, i32, u32)> {
    if wnd(h).is_none() {
        return None;
    }
    let r = window_rect(h);
    let (x, y) = if fl & 2 != 0 { (r[0], r[1]) } else { (x, y) };
    let (cx, cy) = if fl & 1 != 0 { (r[2] - r[0], r[3] - r[1]) } else { (cx, cy) };
    let mut wp = windowpos(h, after, x, y, cx, cy, fl);
    send(h, W_WINDOWPOSCHANGING, 0, &raw mut wp as usize);
    Some((wp.x, wp.y, wp.cx, wp.cy, wp.fl))
}

/// Send WM_WINDOWPOSCHANGED with where the window is now.
pub fn pos_changed(h: u16, after: u32, fl: u32) {
    if wnd(h).is_none() {
        return;
    }
    let r = window_rect(h);
    let mut wp = windowpos(h, after, r[0], r[1], r[2] - r[0], r[3] - r[1], fl);
    send(h, W_WINDOWPOSCHANGED, 0, &raw mut wp as usize);
}

fn set_window_pos_(h: u16, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> bool {
    let mut f = 0;
    if fl & 1 == 0 {
        f |= SWP_SIZE;
    }
    if fl & 2 == 0 {
        f |= SWP_MOVE;
    }
    if fl & 0x14 == 0 && !is_child_style(h) {
        f |= SWP_ACTIVATE;
    }
    // SWP_NOREDRAW (8): PM's.
    let quiet = if fl & 8 != 0 { SWP_NOREDRAW } else { 0 };
    let ok = if f & (SWP_SIZE | SWP_MOVE) != 0 { move_window(h, x, y, cx, cy, f & (SWP_SIZE | SWP_MOVE) | quiet) } else { wnd(h).is_some() };
    if fl & 0x20 != 0 {
        nc_calc_size(h);
    }
    if fl & 0x40 != 0 {
        show_window_(h, if fl & 0x10 != 0 { 8 } else { 5 }, false, quiet);
    }
    if fl & 0x80 != 0 {
        show_window_(h, 0, false, quiet);
    }
    // The Z order: HWND_TOP 0, HWND_BOTTOM 1, HWND_TOPMOST -1,
    // HWND_NOTOPMOST -2, or behind a window.
    if fl & 4 == 0 {
        // HWND_TOPMOST (-1) and HWND_NOTOPMOST (-2) set or clear
        // WS_EX_TOPMOST; PM keeps topmost windows above the others.
        if matches!(after, 0xffff_ffff | 0xffff_fffe) {
            if let Some(w) = wnd(h).filter(|w| w.style & WS_CHILD == 0) {
                let on = after == 0xffff_ffff;
                w.exstyle = if on { w.exstyle | WS_EX_TOPMOST } else { w.exstyle & !WS_EX_TOPMOST };
                unsafe { Rs2WinSetTopmost(w.frame, on as u32) };
            }
        }
        if let Some(fr) = wnd(h).map(|w| w.frame) {
            let behind = match after {
                0 | 0xffff_ffff | 0xffff_fffe => HWND_TOP,
                1 => HWND_BOTTOM,
                a => wnd(hw(a)).map_or(HWND_TOP, |w| w.frame),
            };
            unsafe { WinSetWindowPos(fr, behind, 0, 0, 0, 0, SWP_ZORDER | quiet) };
        }
        restack(h, after);
    }
    if f & SWP_ACTIVATE != 0 && fl & 0x80 == 0 {
        if let Some(fr) = wnd(h).filter(|w| w.style & WS_VISIBLE != 0).map(|w| w.frame) {
            unsafe { WinSetActiveWindow(HWND_DESKTOP, fr) };
        }
    }
    ok
}

/// Every window below a window.
pub fn descendants(h: u16) -> Vec<u16> {
    let mut out = Vec::new();
    for c in children(h) {
        out.push(c);
        out.extend(descendants(c));
    }
    out
}

pub fn destroy_window(h: u16) -> bool {
    let Some((f, top)) = wnd(h).map(|w| (w.frame, w.style & WS_CHILD == 0)) else { return false };
    // Owned pop-ups go first.
    for o in owned_popups(h) {
        destroy_window(o);
    }
    // (Gone, or called again for it while it goes.)
    if wnd(h).is_none_or(|w| w.destroying) {
        return true;
    }
    if crate::hook::has(crate::hook::WH_CBT) && wnd(h).is_some_and(|w| w.created) {
        crate::hook::call(crate::hook::WH_CBT, crate::hook::HCBT_DESTROYWND, h as usize, 0);
    }
    crate::caret::window_gone(h);
    crate::clip::window_going(h);
    crate::mdi::child_gone(h);
    // The window hears WM_DESTROY before its children (PM's destruction
    // tells them; a frame's client hears nothing from PM), WM_NCDESTROY
    // after them.
    if let Some(w) = wnd(h) {
        w.destroying = true;
    }
    send(h, W_DESTROY, 0, 0);
    unsafe { WinDestroyWindow(f) };
    nc_destroy(h);
    // (PM does not tell a destroyed window that another is active.)
    if top {
        activate_app(false);
    }
    true
}

/// Is a window above `h` being destroyed by this thread's DestroyWindow?
fn going_with_parent(h: u16) -> bool {
    let me = crate::tid();
    let mut h = h;
    for _ in 0..64 {
        match wnd(h) {
            Some(w) if w.style & WS_CHILD != 0 && w.parent != 0 => h = w.parent,
            _ => return false,
        }
        if wnd(h).is_some_and(|w| w.destroying && w.tid == me) {
            return true;
        }
    }
    false
}

/// WM_NCDESTROY, to the children that got WM_DESTROY with the window and
/// then to it: all of them still find each other until then (MFC's views
/// ask for their frame in WM_DESTROY).
fn nc_destroy(h: u16) {
    for c in children(h) {
        if wnd(c).is_some_and(|w| w.destroying) {
            nc_destroy(c);
        }
    }
    if wnd(h).is_some() {
        send(h, W_NCDESTROY, 0, 0);
    }
    forget(h);
}

/// Remove a window from the table (its data is freed later).
fn forget(h: u16) {
    if let Some(i) = u().wnds.iter().position(|w| w.hwnd == h) {
        let w = u().wnds.remove(i);
        crate::foreign::free_hwnd(h, w.client);
        u().timers.retain(|t| t.hwnd != h);
        gdi::drop_own(w.client);
        u().gone.push(w);
    }
}

pub fn enable_window(h: u16, on: bool) -> bool {
    let Some(w) = wnd(h) else { return false };
    let was = w.style & WS_DISABLED != 0;
    if was == !on {
        return was;
    }
    if on { w.style &= !WS_DISABLED } else { w.style |= WS_DISABLED }
    let (f, c) = (w.frame, w.client);
    if w.style & WS_CHILD == 0 {
        unsafe {
            WinEnableWindow(f, on as u32);
            if c != f {
                WinEnableWindow(c, on as u32);
            }
        }
    }
    if !on && (focus() == h || is_child(h, focus())) {
        unsafe { WinSetFocus(HWND_DESKTOP, 0) };
    }
    send(h, W_ENABLE, on as usize, 0);
    was
}

pub fn focus() -> u16 {
    hwnd_of(unsafe { WinQueryFocus(HWND_DESKTOP) })
}

/// SetFocus: the previous focus window.
pub fn set_focus(h: u16) -> u16 {
    let old = focus();
    // Another process's window: as with AttachThreadInput on Windows
    // (Microsoft Agent's balloon gives the focus to Word's question box),
    // PM's focus is the system's.
    if h != 0 && wnd(h).is_none() {
        if let Some(p) = crate::foreign::pm(h as u32) {
            if crate::tracing() {
                trace(format_args!("W32 SetFocus {h:#x}: another process's window"));
            }
            unsafe { WinSetFocus(HWND_DESKTOP, p) };
        }
        return old;
    }
    let mut t = h;
    for _ in 0..64 {
        let Some((style, parent)) = wnd(t).map(|w| (w.style, w.parent)) else { break };
        if style & WS_DISABLED != 0 {
            return 0;
        }
        if style & WS_CHILD == 0 {
            break;
        }
        // A child of the desktop (a drop-down list: SetParent(NULL))
        // takes no focus.
        if parent == 0 {
            if style & WS_POPUP == 0 {
                return 0;
            }
            break;
        }
        t = parent;
    }
    if h == 0 {
        unsafe { WinSetFocus(HWND_DESKTOP, 0) };
    } else if old != h {
        if let Some(c) = wnd(h).map(|w| w.client) {
            unsafe { WinSetFocus(HWND_DESKTOP, c) };
        }
    }
    old
}

pub fn set_capture(h: u16) -> u16 {
    let old = hwnd_above(unsafe { WinQueryCapture(HWND_DESKTOP) });
    if let Some(c) = wnd(h).map(|w| w.client) {
        unsafe { WinSetCapture(HWND_DESKTOP, c) };
        capture_changed(old, h);
    } else if h == 0 {
        unsafe { WinSetCapture(HWND_DESKTOP, 0) };
        capture_changed(old, 0);
    }
    old
}

/// ReleaseCapture. The window under the pointer gets a WM_MOUSEMOVE, as
/// on Windows.
pub fn release_capture() {
    let old = unsafe { WinQueryCapture(HWND_DESKTOP) };
    unsafe { WinSetCapture(HWND_DESKTOP, 0) };
    if old != 0 {
        capture_changed(hwnd_above(old), 0);
        unsafe { WinJiggleMouse() };
    }
}

/// WM_CAPTURECHANGED to the window that lost the capture (also when it
/// released it itself): WPF lets go of the mouse then.
fn capture_changed(old: u16, new: u16) {
    if old != 0 && old != new && wnd(old).is_some_and(|w| w.tid == tid()) {
        send(old, W_CAPTURECHANGED, 0, new as usize);
    }
}

// ---- TrackMouseEvent ----

const TME_HOVER: u32 = 1;
const TME_LEAVE: u32 = 2;
const TME_CANCEL: u32 = 0x8000_0000;
const W_MOUSEHOVER: u16 = 0x02a1;
const W_MOUSELEAVE: u16 = 0x02a3;
/// The thread's PM timer that looks where the pointer is meanwhile.
const TRACK_TIMER: u32 = 0x5ffe;

/// A thread's window followed by TrackMouseEvent.
pub struct Track {
    tid: u32,
    hwnd: u16,
    /// TME_HOVER, TME_LEAVE
    flags: u32,
    hover: u32,
    /// Where the pointer has been since when.
    at: (i32, i32),
    since: u32,
}

/// The flags, window and hover time in force for the thread.
pub fn mouse_tracking() -> (u32, u16, u32) {
    let t = tid();
    u().tracks.iter().find(|x| x.tid == t).map_or((0, 0, 0), |x| (x.flags, x.hwnd, x.hover))
}

pub fn track_mouse(h: u16, fl: u32, hover: u32) {
    let t = tid();
    let i = u().tracks.iter().position(|x| x.tid == t);
    let flags = fl & (TME_HOVER | TME_LEAVE);
    if fl & TME_CANCEL != 0 {
        if let Some(i) = i.filter(|&i| u().tracks[i].hwnd == h) {
            u().tracks[i].flags &= !flags;
        }
        return;
    }
    // HOVER_DEFAULT (and 0): 400 ms.
    let hover = if hover == 0 || hover == u32::MAX { 400 } else { hover };
    let old = i.map(|i| u().tracks.remove(i)).filter(|o| o.hwnd == h).map_or(0, |o| o.flags);
    let at = pointer();
    u().tracks.push(Track { tid: t, hwnd: h, flags: flags | old, hover, at, since: crate::kern::tick_count() });
    if i.is_none() {
        unsafe { WinStartTimer(queue().hab, 0, TRACK_TIMER, 50) };
    }
}

/// The pointer, in Windows' screen coordinates.
fn pointer() -> (i32, i32) {
    let mut p = PointL { x: 0, y: 0 };
    unsafe { WinQueryPointerPos(HWND_DESKTOP, &mut p) };
    (p.x, screen_size().1 - 1 - p.y)
}

/// The tracking timer: has the pointer left, or rested?
fn track_tick() {
    let t = tid();
    let i = u().tracks.iter().position(|x| x.tid == t && x.flags != 0 && wnd(x.hwnd).is_some());
    let Some(i) = i else {
        u().tracks.retain(|x| x.tid != t);
        unsafe { WinStopTimer(queue().hab, 0, TRACK_TIMER) };
        return;
    };
    let (x, y) = pointer();
    let h = u().tracks[i].hwnd;
    let cap = by_client(unsafe { WinQueryCapture(HWND_DESKTOP) }).map_or(0, |w| w.hwnd);
    let pm = PointL { x, y: screen_size().1 - 1 - y };
    let over = hwnd_above(unsafe { WinWindowFromPoint(HWND_DESKTOP, &pm, 1) });
    let ((cx, cy), (w, ht)) = (to_client(h, x, y), client_size(h));
    if cap != h && (over != h || cx < 0 || cy < 0 || cx >= w || cy >= ht) {
        if u().tracks[i].flags & TME_LEAVE != 0 {
            post(h, W_MOUSELEAVE, 0, 0);
        }
        u().tracks[i].flags = 0;
        return;
    }
    let k = &mut u().tracks[i];
    let now = crate::kern::tick_count();
    if (x - k.at.0).abs() > 2 || (y - k.at.1).abs() > 2 {
        (k.at, k.since) = ((x, y), now);
    } else if k.flags & TME_HOVER != 0 && now.wrapping_sub(k.since) >= k.hover {
        k.flags &= !TME_HOVER;
        post(h, W_MOUSEHOVER, mouse_keys(0) as usize, ((cy as u32 & 0xffff) << 16 | cx as u32 & 0xffff) as usize);
    }
}

/// Is `h` below `p` (a child, grandchild...)?
pub fn is_child(p: u16, h: u16) -> bool {
    let mut h = h;
    for _ in 0..64 {
        if h == 0 {
            return false;
        }
        let Some(w) = wnd(h) else { return false };
        if w.style & WS_CHILD == 0 {
            return false;
        }
        h = w.parent;
        if h == p {
            return true;
        }
    }
    false
}

pub fn find_window(class: Option<usize>, class_given: bool, title: Option<&[u8]>, parent: Option<u16>, after: u16) -> u16 {
    if class_given && class.is_none() {
        return 0;
    }
    let list: Vec<u16> = match parent {
        Some(p) => children(p),
        None => top_levels(),
    };
    let start = if after != 0 { list.iter().position(|&x| x == after).map_or(list.len(), |i| i + 1) } else { 0 };
    for &h in &list[start.min(list.len())..] {
        let Some(w) = wnd(h) else { continue };
        if class.is_some_and(|ci| ci != w.class) {
            continue;
        }
        if let Some(tt) = title {
            if !window_text(h).eq_ignore_ascii_case(tt) {
                continue;
            }
        }
        return h;
    }
    0
}

/// A window's text.
pub fn window_text(h: u16) -> Vec<u8> {
    let Some(w) = wnd(h) else { return Vec::new() };
    if w.framed {
        let mut b = [0u8; 512];
        let n = unsafe { WinQueryWindowText(w.frame, 512, b.as_mut_ptr()) };
        return crate::kern::from_pm_str(&b[..n.max(0) as usize]);
    }
    w.text.clone()
}

/// A window's title as its caption shows it: what the window answers
/// WM_GETTEXT with, as on NT (the table boxes of Access' query designer
/// keep their own titles).
fn caption_text(h: u16) -> Vec<u8> {
    if !wnd(h).is_some_and(|w| w.created) {
        return window_text(h);
    }
    let mut b = [0u8; 256];
    let n = deliver(h, W_GETTEXT, 256, b.as_mut_ptr() as usize, false) as usize;
    b[..n.min(255)].to_vec()
}

/// Set a window's text without telling the window.
pub fn set_text_raw(h: u16, t: &[u8]) {
    let Some(w) = wnd(h) else { return };
    if w.framed {
        let s = z(&crate::kern::to_pm(t));
        unsafe { WinSetWindowText(w.frame, s.as_ptr()) };
    }
    w.text = t.to_vec();
    crate::foreign::set_title(h, t);
}

/// GetWindow(hwnd, GW_*).
pub fn get_window(h: u16, cmd: u32) -> u16 {
    let siblings = |h: u16| -> Vec<u16> {
        match wnd(h) {
            Some(w) if w.style & WS_CHILD != 0 => children(w.parent),
            _ => top_levels(),
        }
    };
    match cmd {
        0 => siblings(h).first().copied().unwrap_or(0),
        1 => siblings(h).last().copied().unwrap_or(0),
        2 | 3 => {
            let s = siblings(h);
            let Some(i) = s.iter().position(|&x| x == h) else { return 0 };
            if cmd == 2 { s.get(i + 1).copied().unwrap_or(0) } else if i > 0 { s[i - 1] } else { 0 }
        }
        4 => wnd(h).filter(|w| w.style & WS_CHILD == 0).map_or(0, |w| w.parent),
        5 => match children(h).first() {
            Some(&c) => c,
            // Another process's child (Word's contents in Microsoft
            // Agent's balloon): PM's top child, by the system's HWNDs.
            None => {
                let Some(pm) = wnd(h).map(|w| w.client) else { return 0 };
                let top = unsafe { WinQueryWindow(pm, 3) }; // QW_TOP
                if top == 0 {
                    return 0;
                }
                let x = crate::foreign::hwnd_of_pm(top);
                if x <= 0xffff && crate::foreign::pm(x).is_some() { x as u16 } else { 0 }
            }
        },
        // GW_ENABLEDPOPUP
        6 => owned_popups(h).into_iter().find(|&p| wnd(p).is_some_and(|w| w.style & (WS_VISIBLE | WS_DISABLED) == WS_VISIBLE)).unwrap_or(0),
        _ => 0,
    }
}

/// ChildWindowFromPoint(Ex): the child at a client point (CWP_SKIPINVISIBLE
/// 1, CWP_SKIPDISABLED 2, CWP_SKIPTRANSPARENT 4), else the window.
pub fn child_from_point(h: u16, x: i32, y: i32, skip: u32) -> u16 {
    let (cx, cy) = client_size(h);
    if x < 0 || y < 0 || x >= cx || y >= cy {
        return 0;
    }
    for c in children(h) {
        let Some(w) = wnd(c) else { continue };
        if skip & 1 != 0 && w.style & WS_VISIBLE == 0 || skip & 2 != 0 && w.style & WS_DISABLED != 0 || skip & 4 != 0 && w.exstyle & WS_EX_TRANSPARENT != 0 {
            continue;
        }
        let r = window_rect(c);
        if x >= r[0] && x < r[2] && y >= r[1] && y < r[3] {
            return c;
        }
    }
    h
}

/// The child window whose PM frame `pmh` is, or is a part of.
pub fn framed_child(pmh: u32) -> Option<u16> {
    let f = by_frame(pmh).or_else(|| by_frame(unsafe { WinQueryWindow(pmh, QW_PARENT) }))?;
    (f.framed && f.style & WS_CHILD != 0).then_some(f.hwnd)
}

/// InvalidateRect: children too unless the window clips them.
pub fn invalidate(h: u16, r: Option<[i32; 4]>) {
    let Some((c, style)) = wnd(h).map(|w| (w.client, w.style)) else { return };
    let ch = client_height(c);
    let rc = r.map(|r| RectL { l: r[0], b: ch - r[3], r: r[2], t: ch - r[1] });
    let pr = rc.as_ref().map_or(core::ptr::null(), |r| r as *const RectL);
    unsafe { WinInvalidateRect(c, pr, (style & WS_CLIPCHILDREN == 0) as u32) };
}

/// A part of the screen (None: all of it), in whatever windows are there,
/// other programs' and the desktop included.
pub fn invalidate_screen(r: Option<[i32; 4]>) {
    let h = screen_size().1;
    let rc = r.map(|r| RectL { l: r[0], b: h - r[3], r: r[2], t: h - r[1] });
    let pr = rc.as_ref().map_or(core::ptr::null(), |r| r as *const RectL);
    unsafe { WinInvalidateRect(HWND_DESKTOP, pr, 1) };
}

/// The desktop paints now what is invalid of it, and this program's
/// windows.
pub fn update_screen() {
    unsafe { WinUpdateWindow(HWND_DESKTOP) };
    for t in top_levels() {
        crate::user32::UpdateWindow(t as u32);
    }
}

pub fn validate(h: u16, r: Option<[i32; 4]>) {
    let Some(c) = wnd(h).map(|w| w.client) else { return };
    let ch = client_height(c);
    let rc = r.map(|r| RectL { l: r[0], b: ch - r[3], r: r[2], t: ch - r[1] });
    let pr = rc.as_ref().map_or(core::ptr::null(), |r| r as *const RectL);
    unsafe { WinValidateRect(c, pr, 0) };
}

/// RedrawWindow's RDW_INTERNALPAINT and RDW_NOINTERNALPAINT.
pub fn set_internal_paint(h: u16, on: bool) {
    let Some(w) = wnd(h) else { return };
    let new = on && !w.internal_paint;
    w.internal_paint = on;
    let t = w.tid;
    if new && t != tid() {
        // Its thread may be waiting for a message (WM_NULL).
        post_thread(t, 0, 0, 0);
    }
}

/// ScrollWindow(Ex): the client area's bits move; what is uncovered is
/// invalidated (and the child windows move with SW_SCROLLCHILDREN or
/// when the whole area does).
pub fn scroll_window(h: u16, dx: i32, dy: i32, r: Option<[i32; 4]>, clip: Option<[i32; 4]>, children: bool) {
    let Some(c) = wnd(h).map(|w| w.client) else { return };
    let ch = client_height(c);
    let conv = |r: [i32; 4]| RectL { l: r[0], b: ch - r[3], r: r[2], t: ch - r[1] };
    let (rs, cs) = (r.map(conv), clip.map(conv));
    let fl = if r.is_none() || children { 1 | 2 } else { 2 };
    unsafe {
        WinScrollWindow(
            c,
            dx,
            -dy,
            rs.as_ref().map_or(core::ptr::null(), |r| r as *const RectL),
            cs.as_ref().map_or(core::ptr::null(), |r| r as *const RectL),
            0,
            core::ptr::null_mut(),
            fl,
        )
    };
}

/// SetWindowRgn: the window shows, and takes the mouse, only in the
/// region (window coordinates, which the system now owns: it is
/// deleted); 0 removes it. PM's window tree keeps it as a shape that its
/// parent and siblings draw around (Rs2WinSetWindowRgn). Qt (Delphi's
/// CLX) shapes its transparent labels so.
pub fn set_window_rgn(h: u16, r: u16, _redraw: bool) -> bool {
    let Some(f) = wnd(h).map(|w| w.frame) else { return false };
    let rs = if r == 0 { None } else { crate::region::rects(r) };
    if r != 0 {
        crate::gdi32::DeleteObject(r as u32);
        if rs.is_none() {
            return false;
        }
    }
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(f, &mut swp) };
    let hps = crate::bitmap::scratch_ps();
    let pm = match &rs {
        Some(v) => {
            let pm: Vec<RectL> = v.iter().map(|q| RectL { l: q[0], b: swp.cy - q[3], r: q[2], t: swp.cy - q[1] }).collect();
            unsafe { GpiCreateRegion(hps, pm.len() as i32, pm.as_ptr()) }
        }
        None => 0,
    };
    let ok = unsafe { Rs2WinSetWindowRgn(f, pm) } != 0;
    if pm != 0 {
        unsafe { GpiDestroyRegion(hps, pm) };
    }
    if let Some(w) = wnd(h) {
        w.rgn = rs;
    }
    ok
}

/// Whether a window's class has CS_OWNDC.
fn owns_dc(h: u16) -> bool {
    wnd(h).and_then(|w| u().classes.get(w.class)).is_some_and(|c| c.style & CS_OWNDC != 0)
}

/// A CS_OWNDC window's own DC, made when first asked for; None for
/// other windows.
fn own_dc(h: u16) -> Option<u16> {
    if !owns_dc(h) {
        return None;
    }
    let c = wnd(h)?.client;
    if let Some(hdc) = gdi::own_dc(c) {
        return Some(hdc);
    }
    let hdc = cache_dc(h);
    gdi::make_own(hdc);
    Some(hdc).filter(|&d| d != 0)
}

/// GetDC: the window's own DC for a CS_OWNDC class, else a new one.
pub fn get_dc(h: u16) -> u16 {
    own_dc(h).unwrap_or_else(|| cache_dc(h))
}

/// A new DC on the window's client area (0: the screen).
pub fn cache_dc(h: u16) -> u16 {
    let pm = if h == 0 { HWND_DESKTOP } else { wnd(h).map_or(0, |w| w.client) };
    if pm == 0 {
        return 0;
    }
    let hps = unsafe { WinGetPS(pm) };
    gdi::new_dc(hps, pm, client_height(pm), gdi::DcKind::Window)
}

/// SetCursor: the previous cursor.
pub fn set_cursor(c: u32) -> u32 {
    let prev = core::mem::replace(CURSOR.get(), c);
    let own = crate::icon::drawn_cursor(c);
    if crate::icon::get(own).is_some() {
        let p = crate::icon::pm_pointer(own);
        if p != 0 {
            unsafe { WinSetPointer(HWND_DESKTOP, p) };
            return prev;
        }
    }
    let sptr = match c {
        0 => 0,
        _ => crate::icon::system_pointer(c),
    };
    unsafe { WinSetPointer(HWND_DESKTOP, if sptr != 0 { WinQuerySysPointer(HWND_DESKTOP, sptr as i32, 0) } else { 0 }) };
    prev
}

pub fn cursor() -> u32 {
    *CURSOR.get()
}

static CURSOR: Global<u32> = Global::new(crate::icon::cursor_handle(32512));

// ---- Timers ----

/// SetTimer: the timer's ID (a window's: the ID given).
pub fn set_timer(h: u16, id: usize, ms: u32, proc_: usize) -> usize {
    let pm = if h == 0 {
        0
    } else {
        match wnd(h) {
            Some(w) => w.client,
            None => return 0,
        }
    };
    let s = u();
    let t = tid();
    let id = if h == 0 {
        if id != 0 && s.timers.iter().any(|x| x.hwnd == 0 && x.id == id) {
            id
        } else {
            s.next_timer += 1;
            s.next_timer as usize
        }
    } else {
        id
    };
    // PM's timer IDs are 15 bits. A Windows ID that does not fit, or
    // whose low bits another of the window's timers has, gets a free one
    // (Microsoft Agent's are 0x10000000, 0x20000000...); WM_TIMER gives
    // the program its own ID back.
    let pm_id = match s.timers.iter().find(|x| x.hwnd == h && x.id == id) {
        Some(x) => x.pm_id,
        None => {
            let taken = |p: u32| s.timers.iter().any(|x| x.hwnd == h && x.pm_id == p);
            let p = id as u32 & 0x7fff;
            if p != 0 && (h == 0 || p as usize == id) && !taken(p) {
                p
            } else {
                match (0x6000..0x7000u32).find(|&p| !taken(p)) {
                    Some(p) => p,
                    None => return 0,
                }
            }
        }
    };
    if unsafe { WinStartTimer(queue().hab, pm, pm_id, ms.max(1)) } == 0 {
        return 0;
    }
    s.timers.retain(|x| !(x.hwnd == h && x.id == id));
    s.timers.push(Timer { hwnd: h, id, pm_id, proc_, tid: t });
    if h == 0 { id } else { id.max(1) }
}

pub fn kill_timer(h: u16, id: usize) -> bool {
    let Some(i) = u().timers.iter().position(|t| t.hwnd == h && t.id == id) else { return false };
    let t = u().timers.remove(i);
    let pm = wnd(h).map_or(0, |w| w.client);
    unsafe { WinStopTimer(queue().hab, pm, t.pm_id) };
    true
}

// ---- Posting and the message loop ----

// PM's messages have two 32-bit parameters. Those of a 64-bit program
// that do not fit (sign-extended ones too) wait in FAR while the message is
// in the queue, which has their number: messages that a program gets late
// or never keep their places, so the oldest of many goes when they are
// used up.
const FAR_SLOTS: usize = 1024;
static FAR: Global<(Vec<(usize, usize)>, usize)> = Global::new((Vec::new(), 0));
static FAR_LOCK: crate::Lock = crate::Lock::new();

/// A posted message whose parameters are in FAR (mp1: which).
const POSTED_FAR: u32 = 0x0009_0000;

fn far_params(i: u32) -> Option<(usize, usize)> {
    FAR_LOCK.with(|| FAR.get().0.get(i as usize).copied())
}

/// Post to a PM window, or to a queue.
fn pm_post(pm: Option<u32>, hmq: u32, m: u16, wp: usize, lp: usize) -> bool {
    let (mut msg, mut mp1, mp2) = (POSTED | m as u32, wp as u32, lp as u32);
    if mp1 as usize != wp || mp2 as usize != lp {
        let i = FAR_LOCK.with(|| {
            let (v, next) = FAR.get();
            if let Some(i) = v.iter().position(|&x| x == (wp, lp)) {
                return i;
            }
            let i = *next % FAR_SLOTS;
            *next += 1;
            if i < v.len() { v[i] = (wp, lp) } else { v.push((wp, lp)) }
            i
        });
        (msg, mp1) = (POSTED_FAR | m as u32, i as u32);
    }
    unsafe {
        match pm {
            Some(pm) => WinPostMsg(pm, msg, mp1, mp2) != 0,
            None => WinPostQueueMsg(hmq, msg, mp1, mp2) != 0,
        }
    }
}

/// What another thread of the process sends in mp1's place.
#[cfg(target_arch = "x86_64")]
struct Sent {
    wp: usize,
    lp: usize,
    r: usize,
}

/// Send to a window of another thread (XSEND_A, XSEND_W): its thread
/// answers in `pm_sent`. A 64-bit program's parameters and result are on
/// this thread's stack.
fn pm_send(pm: u32, msg: u32, wp: usize, lp: usize) -> usize {
    #[cfg(target_arch = "x86")]
    return unsafe { WinSendMsg(pm, msg, wp as u32, lp as u32) } as usize;
    #[cfg(target_arch = "x86_64")]
    {
        let mut s = Sent { wp, lp, r: 0 };
        unsafe { WinSendMsg(pm, msg, &raw mut s as u32, SENT) };
        s.r
    }
}

/// mp2 of a message with a `Sent` in mp1 (another process sends the two
/// parameters themselves).
#[cfg(target_arch = "x86_64")]
const SENT: u32 = 0x5e47_a110;

fn pm_sent(mp1: u32, mp2: u32, f: impl FnOnce(usize, usize) -> usize) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if mp2 == SENT {
        let s = mp1 as usize as *mut Sent;
        let (wp, lp) = unsafe { ((*s).wp, (*s).lp) };
        let r = f(wp, lp);
        unsafe { (*s).r = r };
        return r as u32;
    }
    f(mp1 as usize, mp2 as usize) as u32
}

/// PostMessage: to a window's queue (0: the thread's).
pub fn post(h: u16, m: u16, wp: usize, lp: usize) -> bool {
    if h == 0xffff {
        for t in top_levels() {
            post(t, m, wp, lp);
        }
        return true;
    }
    let pm = match wnd(h) {
        Some(w) => w.client,
        None if h == 0 => return pm_post(None, queue().hmq, m, wp, lp),
        None => return crate::fail(1400, false), // ERROR_INVALID_WINDOW_HANDLE
    };
    pm_post(Some(pm), 0, m, wp, lp)
}

/// PostThreadMessage.
pub fn post_thread(t: u32, m: u16, wp: usize, lp: usize) -> bool {
    match crate::queue_of(t) {
        Some(q) if q.hmq != 0 => pm_post(None, q.hmq, m, wp, lp),
        _ => crate::fail(1444, false), // ERROR_INVALID_THREAD_ID
    }
}

/// Windows key state bits for a mouse message's wParam.
fn mouse_keys(msg: u32) -> u32 {
    let down = |vk| unsafe { WinGetKeyState(HWND_DESKTOP, vk) } & 0x8000 != 0;
    let mut k = 0;
    if down(1) || msg == 0x71 || msg == 0x73 {
        k |= 0x0001;
    }
    if down(2) || msg == 0x74 || msg == 0x76 {
        k |= 0x0002;
    }
    if down(3) || msg == 0x77 || msg == 0x79 {
        k |= 0x0010;
    }
    if down(9) {
        k |= 0x0004;
    }
    if down(10) {
        k |= 0x0008;
    }
    if matches!(msg, 0x72 | 0x75 | 0x78) {
        k &= !match msg {
            0x72 => 0x0001,
            0x75 => 0x0002,
            _ => 0x0010,
        };
    }
    k
}

/// PM virtual keys -> Windows virtual keys.
const VKEYS: [(u16, u16); 26] = [
    (0x01, 0x01), // BUTTON1: LBUTTON
    (0x02, 0x02), // BUTTON2: RBUTTON
    (0x03, 0x04), // BUTTON3: MBUTTON
    (0x05, 0x08), // BACKSPACE
    (0x06, 0x09), // TAB
    (0x07, 0x09), // BACKTAB
    (0x08, 0x0d), // NEWLINE
    (0x1e, 0x0d), // ENTER
    (0x09, 0x10), // SHIFT
    (0x0a, 0x11), // CTRL
    (0x0b, 0x12), // ALT
    (0x0d, 0x13), // PAUSE
    (0x0e, 0x14), // CAPSLOCK
    (0x0f, 0x1b), // ESC
    (0x10, 0x20), // SPACE
    (0x11, 0x21), // PAGEUP
    (0x12, 0x22), // PAGEDOWN
    (0x13, 0x23), // END
    (0x14, 0x24), // HOME
    (0x15, 0x25), // LEFT
    (0x16, 0x26), // UP
    (0x17, 0x27), // RIGHT
    (0x18, 0x28), // DOWN
    (0x19, 0x2c), // PRINTSCRN
    (0x1a, 0x2d), // INSERT
    (0x1b, 0x2e), // DELETE
];

fn vkey(pm_vk: u16, ch: u16) -> u16 {
    if let Some(&(_, w)) = VKEYS.iter().find(|v| v.0 == pm_vk) {
        return w;
    }
    match pm_vk {
        0x1d => 0x90,                         // NUMLOCK
        0x1c => 0x91,                         // SCRLLOCK
        0x20..=0x2b => 0x70 + (pm_vk - 0x20), // F1-F12
        _ => {
            let c = (ch as u8).to_ascii_uppercase();
            if c.is_ascii_alphanumeric() { c as u16 } else { 0 }
        }
    }
}

/// The Windows virtual key of a character key's set-1 scan code.
fn scan_vkey(scan: u8) -> Option<u16> {
    let c = scan_letter(scan);
    if c != 0 {
        return Some(c.to_ascii_uppercase() as u16);
    }
    Some(match scan {
        0x27 => 0xba,
        0x0d => 0xbb,
        0x33 => 0xbc,
        0x0c => 0xbd,
        0x34 => 0xbe,
        0x35 => 0xbf,
        0x29 => 0xc0,
        0x1a => 0xdb,
        0x2b => 0xdc,
        0x1b => 0xdd,
        0x28 => 0xde,
        0x37 => 0x6a,
        0x4a => 0x6d,
        0x4e => 0x6b,
        _ => return None,
    })
}

fn scan_letter(scan: u8) -> u8 {
    const ROWS: [(u8, &[u8]); 4] = [(0x02, b"1234567890"), (0x10, b"qwertyuiop"), (0x1e, b"asdfghjkl"), (0x2c, b"zxcvbnm")];
    for (base, keys) in ROWS {
        if scan >= base && ((scan - base) as usize) < keys.len() {
            return keys[(scan - base) as usize];
        }
    }
    0
}

/// What PM's key state calls take for a Windows virtual key: PM's own, or
/// SCAN_KEY | scan code for the character keys, which have none in PM.
fn pm_key(vk: u16) -> Option<u16> {
    const SCAN_KEY: u16 = 0x100;
    pm_vk(vk).or_else(|| (1..0x54u8).find(|&s| scan_vkey(s) == Some(vk)).map(|s| SCAN_KEY | s as u16))
}

/// PM's virtual key for a Windows one (None: it has none).
fn pm_vk(vk: u16) -> Option<u16> {
    Some(match vk {
        0x90 => 0x1d,
        0x91 => 0x1c,
        0x70..=0x7b => 0x20 + (vk - 0x70),
        0xa0 | 0xa1 => 0x09,
        0xa2 | 0xa3 => 0x0a,
        0xa4 | 0xa5 => 0x0b,
        _ => VKEYS.iter().find(|v| v.1 == vk)?.0,
    })
}

/// GetKeyState: bit 15 down, bit 0 toggled.
pub fn key_state(vk: u16) -> u16 {
    let Some(pm) = pm_key(vk) else { return 0 };
    let s = unsafe { WinGetKeyState(HWND_DESKTOP, pm as i32) };
    (if s & 0x8000 != 0 { 0x8000 } else { 0 }) | (s & 1) as u16
}

/// The same as the keyboard has it now (GetAsyncKeyState), not as of the
/// last message read; bit 0: pressed since the last call.
pub fn async_key_state(vk: u16) -> u16 {
    let Some(pm) = pm_key(vk) else { return 0 };
    let s = unsafe { Rs2WinGetAsyncKeyState(pm as i32) };
    (if s & 0x8000 != 0 { 0x8000 } else { 0 }) | (s & 1) as u16
}

/// SetKeyboardState: the 256 Windows key states (0x80 down, 0x01
/// toggled) into PM's table, which GetKeyState reads and input updates.
/// Delphi's TMaskEdit sends itself VK_LEFT with Shift set down this way.
pub fn set_key_states(t: &[u8; 256]) {
    let mut pm = [0u8; 256];
    unsafe { WinSetKeyboardStateTable(HWND_DESKTOP, pm.as_mut_ptr(), 0) };
    for vk in 0..256u16 {
        // The left and right keys share PM's: the generic key's state.
        if (0xa0..=0xa5).contains(&vk) {
            continue;
        }
        if let Some(p) = pm_vk(vk) {
            pm[p as usize] = t[vk as usize] & 0x81;
        }
    }
    unsafe { WinSetKeyboardStateTable(HWND_DESKTOP, pm.as_mut_ptr(), 1) };
}

/// MessageBeep(0).
pub fn call_beep() {
    unsafe { WinAlarm(HWND_DESKTOP, 2) };
}

/// Move and size a window to a rectangle of its parent's (or the
/// screen's) coordinates.
pub fn move_to(h: u16, r: [i32; 4]) {
    move_window(h, r[0], r[1], r[2] - r[0], r[3] - r[1], SWP_MOVE | SWP_SIZE);
}

pub fn key_down(vk: u16) -> bool {
    key_state(vk) & 0x8000 != 0
}

/// Translate a PM message for a Windows window into the Windows one:
/// (msg, wParam, lParam).
fn translate_pm(w_hwnd: u16, q: &QMsg) -> Option<(u16, usize, usize)> {
    let w = wnd(w_hwnd)?;
    let ch = client_height(w.client);
    let cls_style = u().classes.get(w.class).map_or(0, |c| c.style);
    let point = |mp: u32| {
        let x = mp as i16 as i32;
        let y = (mp >> 16) as i16 as i32;
        ((ch - 1 - y) as u32 & 0xffff) << 16 | x as u32 & 0xffff
    };
    Some(match q.msg {
        WM_PAINT => (W_PAINT, 0, 0),
        WM_TIMER => {
            let t = u().timers.iter().find(|t| t.pm_id == q.mp1 & 0xffff && t.hwnd == w_hwnd);
            // (PM's own, the caret's above all, are PM's business: Git
            // Bash's window calls the function a timer's ID points to.)
            let t = t?;
            (W_TIMER, t.id, t.proc_)
        }
        WM_MOUSEMOVE => (W_MOUSEMOVE, mouse_keys(q.msg) as usize, point(q.mp1) as usize),
        // The wheel: WM_MOUSEWHEEL with the amount and the keys in
        // wParam, the pointer in screen coordinates.
        WM_RS2_WHEEL | WM_RS2_HWHEEL => {
            let sy = screen_size().1;
            let (x, y) = (q.mp1 as i16 as i32, (q.mp1 >> 16) as i16 as i32);
            let m = if q.msg == WM_RS2_WHEEL { W_MOUSEWHEEL } else { W_MOUSEHWHEEL };
            (m, ((q.mp2 & 0xffff) << 16 | mouse_keys(0)) as usize, (((sy - 1 - y) as u32 & 0xffff) << 16 | x as u32 & 0xffff) as usize)
        }
        0x71..=0x79 => {
            let i = q.msg - 0x71;
            let (button, kind) = (i / 3, i % 3);
            let base = [0x201u16, 0x204, 0x207][button as usize];
            let kind = if kind == 2 && cls_style & CS_DBLCLKS == 0 { 0 } else { kind };
            (base + kind as u16, mouse_keys(q.msg) as usize, point(q.mp1) as usize)
        }
        WM_CHAR => {
            let fs = q.mp1 as u16;
            let (repeat, scan) = ((q.mp1 >> 16) as u8 as u32, (q.mp1 >> 24) as u32);
            let (mut chr, pvk) = (q.mp2 as u16, (q.mp2 >> 16) as u16);
            let up = fs & 0x0040 != 0;
            let alt = fs & 0x0020 != 0;
            let ctrl = fs & 0x0010 != 0;
            let mut fs = fs;
            if (alt || ctrl) && fs & 0x0003 == 0 {
                let c = scan_letter(scan as u8);
                if c != 0 {
                    chr = c as u16;
                    fs |= 0x0001;
                }
            }
            let vk = if fs & 0x0002 != 0 { vkey(pvk, chr) } else { scan_vkey(scan as u8).unwrap_or_else(|| vkey(0, chr)) };
            if vk == 0 && fs & 0x0001 == 0 {
                return None;
            }
            let sys = alt || vk == 0x79;
            // Bit 24: an extended key (the cursor block).
            let ext = if fs & 0x0002 != 0 && (0x11..=0x1b).contains(&pvk) { 1 << 24 } else { 0 };
            let lp = repeat.max(1) | scan << 16 | ext | if alt { 1 << 29 } else { 0 } | if up { 0xc000_0000 } else { 0 };
            let m = match (up, sys) {
                (false, false) => W_KEYDOWN,
                (true, false) => W_KEYUP,
                (false, true) => W_SYSKEYDOWN,
                (true, true) => W_SYSKEYUP,
            };
            let wp = if vk != 0 { vk } else { chr & 0xff } as u32;
            if !up && fs & 0x0001 != 0 && chr != 0 {
                let c = crate::kern::from_pm((chr & 0xff) as u8) as u16;
                let c = if ctrl && !alt && (c as u8).is_ascii_alphabetic() { c & 0x1f } else { c };
                let cs = &mut u().chars;
                if !cs.iter().any(|x| x.0 == q.time && x.1 == w_hwnd && x.3 == lp as usize) {
                    // An earlier press of the key that never went through
                    // TranslateMessage (an accelerator took it, say) has
                    // no character any more: it must not become this
                    // one's (Ctrl+A's ^A typed for a later "a").
                    cs.retain(|x| !(x.1 == w_hwnd && x.2 == wp as usize && x.3 == lp as usize));
                    if cs.len() >= 32 {
                        cs.remove(0);
                    }
                    cs.push((q.time, w_hwnd, wp as usize, lp as usize, if alt { W_SYSCHAR } else { W_CHAR }, c as u32));
                }
            }
            (m, wp as usize, lp as usize)
        }
        m if m & 0xffff_0000 == POSTED => ((m & 0xffff) as u16, q.mp1 as usize, q.mp2 as usize),
        m if m & 0xffff_0000 == POSTED_FAR => far_params(q.mp1).map(|(wp, lp)| ((m & 0xffff) as u16, wp, lp))?,
        // DDE from another process (a Win32 program's: the host has its
        // own).
        m if crate::kern::host().is_none() && crate::dde::is_w16x(m) => crate::dde::incoming(m, q.mp1, q.mp2, Some(q.time)),
        // A PM program's DDE server.
        m if crate::kern::host().is_none() && crate::dde::is_pm_dde(m) => crate::dde::from_pm(m, q.mp1, q.mp2, q.time),
        // The clipboard's (WIN16 translates its own).
        m if crate::kern::host().is_none() && crate::clip::is_message(m) => crate::clip::translate(m, q.mp1),
        _ => return crate::kern::translate(w_hwnd, q),
    })
}

/// The oldest PM queue message that is a Windows message of the range
/// (taken off the queue if `remove`).
fn peek_range(hab: u32, filter: u32, lo: u32, hi: u32, remove: bool) -> Option<QMsg> {
    let has = |a: u32, b: u32| lo <= b && a <= hi;
    let mut ranges: Vec<(u32, u32)> = alloc::vec![(POSTED | lo.min(0xffff), POSTED | hi.min(0xffff))];
    if crate::W == 8 {
        ranges.push((POSTED_FAR | lo.min(0xffff), POSTED_FAR | hi.min(0xffff)));
    }
    if let Some(b) = crate::kern::posted_base() {
        // (with the host's flag bits under the base)
        ranges.push((b | lo.min(0xffff), b | 0x001f_ffff));
    } else if has(0x3e0, 0x3e8) {
        // Other processes' DDE messages (dde.rs).
        ranges.push(crate::dde::range(lo));
    }
    if has(0x3e0, 0x3e8) {
        // PM programs' DDE (ours, or the host's).
        ranges.extend(crate::dde::PM_RANGES);
    }
    if has(0x100, 0x109) {
        ranges.push((WM_CHAR, WM_CHAR));
    }
    if has(0x200, 0x20d) {
        ranges.push((WM_MOUSEMOVE, 0x79));
    }
    if has(0x20a, 0x20a) || has(0x20e, 0x20e) {
        ranges.push((WM_RS2_WHEEL, WM_RS2_HWHEEL));
    }
    if has(0x0f, 0x0f) {
        ranges.push((WM_PAINT, WM_PAINT));
    }
    if has(0x113, 0x113) {
        ranges.push((WM_TIMER, WM_TIMER));
    }
    let mut best: Option<(QMsg, (u32, u32))> = None;
    for r in ranges {
        let mut q = QMsg::default();
        if unsafe { WinPeekMsg(hab, &mut q, filter, r.0, r.1, PM_NOREMOVE) } == 0 {
            continue;
        }
        let Some((_, m, _, _)) = win_message(&q) else { continue };
        if (m as u32) < lo || m as u32 > hi {
            continue;
        }
        if best.as_ref().is_none_or(|b| q.time < b.0.time) {
            best = Some((q, r));
        }
    }
    let (q, r) = best?;
    if remove {
        let mut q2 = QMsg::default();
        unsafe { WinPeekMsg(hab, &mut q2, filter, r.0, r.1, PM_REMOVE) };
        return Some(q2);
    }
    Some(q)
}

/// The character TranslateMessage made that comes next, for `h` or one of
/// its child windows, or (0) any window of the thread, of the message
/// range (0, 0: all): as PM's message (taken off if `remove`).
fn ready_char(h: u16, lo: u32, hi: u32, remove: bool) -> Option<QMsg> {
    if u().ready.is_empty() {
        return None;
    }
    let t = tid();
    let ours = |q: &QMsg| hwnd_of(q.hwnd);
    u().ready.retain(|(_, q)| ours(q) != 0);
    let wanted = |q: &QMsg| {
        let (k, m) = (ours(q), q.msg & 0xffff);
        (h == 0 || k == h || is_child(h, k)) && (lo == 0 && hi == 0 || (lo..=hi.max(lo)).contains(&m))
    };
    let i = u().ready.iter().position(|(x, q)| *x == t && wanted(q))?;
    Some(if remove { u().ready.remove(i).1 } else { u().ready[i].1 })
}

/// The WM_PAINT RedrawWindow(RDW_INTERNALPAINT) asked for, for `h` or
/// one of its child windows, or (0) any window of the thread: as PM's
/// message (taken off if `remove`). Windows makes it when no other
/// message waits, as it does all its paint messages.
fn internal_paint(h: u16, remove: bool) -> Option<QMsg> {
    let t = tid();
    let wanted = |w: &&Box<Wnd>| w.internal_paint && w.tid == t && w.style & WS_VISIBLE != 0;
    let k = u().wnds.iter().filter(wanted).map(|w| w.hwnd).find(|&k| h == 0 || k == h || is_child(h, k))?;
    let w = wnd(k)?;
    if remove {
        w.internal_paint = false;
    }
    let time = unsafe { WinGetCurrentTime(queue().hab) };
    Some(QMsg { hwnd: w.client, msg: WM_PAINT, time, ..QMsg::default() })
}

/// A MSG: hwnd, message, wParam, lParam, time, pt.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Msg {
    pub hwnd: u32,
    pub msg: u32,
    pub wp: usize,
    pub lp: usize,
    pub time: u32,
    pub x: i32,
    pub y: i32,
}

impl Msg {
    pub fn write(&self, p: usize) {
        if p == 0 {
            return;
        }
        use crate::{W, wr32, wrw};
        wrw(p, 0, crate::handle(self.hwnd));
        wr32(p, W, self.msg);
        wrw(p, 2 * W, self.wp);
        wrw(p, 3 * W, self.lp);
        for (i, x) in [self.time, self.x as u32, self.y as u32].iter().enumerate() {
            wr32(p, 4 * W + 4 * i, *x);
        }
    }

    pub fn read(p: usize) -> Option<Msg> {
        if p == 0 {
            return None;
        }
        use crate::{W, rd32, rdw};
        let r = |i: usize| rd32(p, 4 * W + 4 * i);
        Some(Msg { hwnd: rd32(p, 0), msg: rd32(p, W), wp: rdw(p, 2 * W), lp: rdw(p, 3 * W), time: r(0), x: r(1) as i32, y: r(2) as i32 })
    }
}

/// GetMessage / PeekMessage (flags given): the next message for the
/// thread's windows (and the thread); PM's other messages are
/// dispatched on the way. The range applies to both (0, 0: all).
pub fn get_message(h: u16, lo: u32, hi: u32, peek: Option<u32>) -> Option<Msg> {
    collect();
    let hab = queue().hab;
    let filter = if h == 0 { 0 } else { wnd(h).map_or(0, |w| w.client) };
    let ranged = lo != 0 || hi != 0;
    let paints = (lo..=hi.max(lo)).contains(&(W_PAINT as u32));
    // PeekMessage that finds nothing lets the host's other tasks run,
    // then looks once more (unless PM_NOYIELD).
    let mut yielded = crate::kern::host().is_none();
    loop {
        crate::kern::poll(false);
        let mut q = QMsg::default();
        let ready = ready_char(h, lo, hi, peek.is_none_or(|fl| fl & 1 != 0));
        match peek {
            _ if ready.is_some() => q = ready?,
            None if !ranged => {
                let idle = unsafe { WinPeekMsg(hab, &mut q, filter, 0, 0, PM_NOREMOVE) } == 0;
                let paint = if idle { internal_paint(h, true) } else { None };
                if idle && paint.is_none() {
                    crate::kern::poll(true);
                }
                match paint {
                    Some(m) => q = m,
                    None => {
                        crate::kern::wait(|| unsafe { WinGetMsg(hab, &mut q, filter, 0, 0) });
                    }
                }
            }
            None => match peek_range(hab, filter, lo, hi.max(lo), true).or_else(|| paints.then(|| internal_paint(h, true)).flatten()) {
                Some(m) => q = m,
                None => {
                    // Wait for anything, then look again.
                    unsafe { WinPeekMsg(hab, &mut q, 0, 0, 0, PM_NOREMOVE) };
                    let mut w = QMsg::default();
                    if unsafe { WinPeekMsg(hab, &mut w, 0, 0, 0, PM_NOREMOVE) } == 0 {
                        crate::kern::poll(true);
                        crate::kern::wait(|| unsafe { os2::DosSleep(10) });
                    }
                    continue;
                }
            },
            Some(fl) if ranged => match peek_range(hab, filter, lo, hi.max(lo), fl & 1 != 0).or_else(|| paints.then(|| internal_paint(h, fl & 1 != 0)).flatten()) {
                Some(m) => q = m,
                None => {
                    if fl & 2 != 0 || yielded {
                        return None;
                    }
                    crate::kern::poll(true);
                    yielded = true;
                    continue;
                }
            },
            Some(fl) => {
                if unsafe { WinPeekMsg(hab, &mut q, filter, 0, 0, PM_NOREMOVE) } != 0 {
                    let ours = q.msg == WM_QUIT || win_message(&q).is_some();
                    if !ours || fl & 1 != 0 {
                        unsafe { WinPeekMsg(hab, &mut q, filter, 0, 0, PM_REMOVE) };
                    }
                } else if let Some(m) = internal_paint(h, fl & 1 != 0) {
                    q = m;
                } else {
                    if fl & 2 != 0 || yielded {
                        return None;
                    }
                    crate::kern::poll(true);
                    yielded = true;
                    continue;
                }
            }
        }
        if q.msg == WM_QUIT {
            let sy = screen_size().1;
            return Some(Msg { hwnd: 0, msg: W_QUIT as u32, wp: q.mp1 as usize, lp: 0, time: q.time, x: q.x, y: sy - 1 - q.y });
        }
        let Some((mut hwnd, mut msg, mut wp, mut lp)) = win_message(&q) else {
            if crate::kern::foreign(&q) {
                continue;
            }
            if q.msg == WM_TIMER && q.hwnd == 0 && q.mp1 & 0xffff == TRACK_TIMER {
                track_tick();
                continue;
            }
            if q.msg == WM_REALIZEPALETTE && q.hwnd == 0 {
                palette_changed(q.mp1);
                continue;
            }
            if matches!(q.msg, WM_BUTTON1DOWN | 0x0074 | 0x0077) {
                crate::mdi::frame_pressed(q.hwnd);
            }
            unsafe { WinDispatchMsg(hab, &q) };
            continue;
        };
        let mut hit = HTCLIENT as i32;
        if msg == W_PAINT && peek.is_none_or(|fl| fl & 1 != 0)
            && let Some(w) = wnd(hwnd)
        {
            // One paint does for RedrawWindow's internal one too.
            w.internal_paint = false;
        }
        if (0x200..=0x20d).contains(&msg) {
            // The window with the capture has the mouse, whatever PM
            // addressed the message to when it was queued: a release
            // queued before the press's SetCapture (Delphi's designer
            // takes the capture for its form when a component icon is
            // pressed; without the release it kept it, and the next click,
            // anywhere, selected the form).
            // (Messages a program posts go where it posted them.)
            let input = !matches!(q.msg & 0xffff_0000, POSTED | POSTED_FAR);
            let cap = if input { by_client(unsafe { WinQueryCapture(HWND_DESKTOP) }).map_or(0, |w| w.hwnd) } else { 0 };
            if msg == W_MOUSEWHEEL {
                // (in screen coordinates: no hit testing; the capture
                // window has it)
                if cap != 0 {
                    hwnd = cap;
                }
            } else if cap != 0 {
                if cap != hwnd {
                    let (sx, sy) = to_screen(hwnd, lp as i16 as i32, (lp >> 16) as i16 as i32);
                    let (x, y) = to_client(cap, sx, sy);
                    lp = ((y as u16 as u32) << 16 | x as u16 as u32) as usize;
                }
                hwnd = cap;
            } else {
                (hwnd, lp, hit) = hit_target(hwnd, lp);
            }
        }
        // A place the window says is its title bar, border or button
        // (HTCAPTION to HTHELP) has the WM_NC form of the mouse messages.
        let nc = (2..=21).contains(&hit) && (0x200..=0x209).contains(&msg);
        let said = if nc { (msg as u32 - 0x160) << 16 | hit as u32 } else { (msg as u32) << 16 | 1 };
        if msg == W_MOUSEMOVE || (0x201..=0x209).contains(&msg) {
            send(hwnd, W_SETCURSOR, hwnd as usize, said as usize);
        }
        if matches!(msg, W_LBUTTONDOWN | W_RBUTTONDOWN | W_MBUTTONDOWN) && peek.is_none_or(|fl| fl & 1 != 0) {
            // WM_MOUSEACTIVATE (the top-level window, HTCLIENT and the
            // message) when the click is in any window but the active one,
            // so in a child of the active one too (MFC makes the view
            // clicked its frame's active view then, which commands go to:
            // FrontPage's folder list). Of an inactive one, a window
            // that answers MA_NOACTIVATE(ANDEAT) is not activated
            // (Delphi's menus), "and eat" drops the click.
            let top = top_level(hwnd);
            let active = hwnd_of(unsafe { WinQueryActiveWindow(HWND_DESKTOP) });
            // A child window moved to the desktop (Delphi's popup lists:
            // SetParent(NULL)) is not a window that can be active: a click
            // on it activates nothing, as on Windows.
            let child_of_desktop = wnd(top).is_some_and(|w| w.style & WS_CHILD != 0);
            if top != active && top != 0 && !child_of_desktop {
                let r = send(hwnd, W_MOUSEACTIVATE, top as usize, said as usize);
                u().no_activate = (r == 3 || r == 4).then_some(hwnd);
                if r < 3 {
                    if let Some(f) = wnd(top).map(|w| w.frame) {
                        unsafe { WinSetActiveWindow(HWND_DESKTOP, f) };
                    }
                }
                if r == 2 || r == 4 {
                    continue;
                }
            } else if top == active && hwnd != top && top != 0 && matches!(send(hwnd, W_MOUSEACTIVATE, top as usize, said as usize), 2 | 4) {
                continue;
            }
            parent_notify_click(hwnd, msg, lp);
        }
        if nc {
            let (x, y) = to_screen(hwnd, lp as i16 as i32, (lp >> 16) as i16 as i32);
            (msg, wp, lp) = (msg - 0x160, hit as usize, ((y as u16 as u32) << 16 | x as u16 as u32) as usize);
        }
        // WH_KEYBOARD hooks may take a key (virtual key, key data).
        if (0x100..=0x105).contains(&msg) && crate::hook::key(wp, lp) {
            continue;
        }
        let sy = screen_size().1;
        let mut m = Msg { hwnd: hwnd as u32, msg: msg as u32, wp, lp, time: q.time, x: q.x, y: sy - 1 - q.y };
        // WH_GETMESSAGE hooks see (and may change) the message.
        crate::hook::got(&mut m, peek.is_none_or(|fl| fl & 1 != 0));
        crate::kern::observe(crate::hook::WH_GETMESSAGE, &m);
        if matches!(msg, W_KEYDOWN | W_SYSKEYDOWN)
            && matches!(q.msg & 0xffff_0000, POSTED | POSTED_FAR)
            && peek.is_none_or(|fl| fl & 1 != 0)
            && crate::kern::host().is_none()
        {
            // A key a program posts: TranslateMessage makes its character
            // of the virtual key and the keyboard's state.
            let (ctrl, alt) = (key_down(0x11), key_down(0x12));
            if let Some(c) = crate::user32::vk_char(wp as u32, key_down(0x10), key_state(0x14) & 1 != 0, ctrl && !alt) {
                let cs = &mut u().chars;
                if cs.len() >= 32 {
                    cs.remove(0);
                }
                cs.push((q.time, hwnd, wp, lp, if msg == W_KEYDOWN { W_CHAR } else { W_SYSCHAR }, c as u32));
            }
        }
        u().msg_time = q.time;
        u().msg_pos = (m.y as u32 & 0xffff) << 16 | m.x as u32 & 0xffff;
        u().last = Some((hwnd, msg, q));
        return Some(m);
    }
}

pub fn message_time() -> u32 {
    u().msg_time
}

pub fn message_pos() -> u32 {
    u().msg_pos
}

/// WaitMessage: until a message is in the queue.
pub fn wait_message() {
    let hab = queue().hab;
    let mut q = QMsg::default();
    while unsafe { WinPeekMsg(hab, &mut q, 0, 0, 0, PM_NOREMOVE) } == 0 && internal_paint(0, false).is_none() && ready_char(0, 0, 0, false).is_none() {
        crate::kern::poll(true);
        crate::kern::wait(|| unsafe { os2::DosSleep(10) });
    }
}

/// The Windows message (hwnd, msg, wParam, lParam) of a PM queue
/// message, if it is one for the thread.
fn win_message(q: &QMsg) -> Option<(u16, u16, usize, usize)> {
    let h = by_client(q.hwnd).map_or(0, |w| w.hwnd);
    if h != 0 {
        return translate_pm(h, q).map(|(m, wp, lp)| (h, m, wp, lp));
    }
    if q.msg & 0xffff_0000 == POSTED && (q.hwnd == 0 || hwnd_of(q.hwnd) == 0) {
        return Some((0, q.msg as u16, q.mp1 as usize, q.mp2 as usize));
    }
    if q.msg & 0xffff_0000 == POSTED_FAR && (q.hwnd == 0 || hwnd_of(q.hwnd) == 0) {
        return far_params(q.mp1).map(|(wp, lp)| (0, q.msg as u16, wp, lp));
    }
    if q.msg == WM_TIMER && q.hwnd == 0 {
        let t = u().timers.iter().find(|t| t.hwnd == 0 && t.pm_id == q.mp1 & 0xffff)?;
        return Some((0, W_TIMER, t.id, t.proc_));
    }
    None
}

/// TranslateMessage: WM_CHAR (WM_SYSCHAR) for a key with a character.
pub fn translate(m: &Msg) -> bool {
    let (h, msg) = (hw(m.hwnd), m.msg as u16);
    if msg != W_KEYDOWN && msg != W_SYSKEYDOWN {
        return false;
    }
    let cs = &mut u().chars;
    // The key's own press (its time), else (a MSG a program made up)
    // the latest of the key.
    let same = |x: &(u32, u16, usize, usize, u16, u32)| x.1 == h && x.2 == m.wp && x.3 == m.lp;
    let Some(i) = cs.iter().position(|x| same(x) && x.0 == m.time).or_else(|| cs.iter().rposition(same)) else { return false };
    let (_, _, _, _, cm, c) = cs.remove(i);
    let pm = wnd(h).map_or(0, |w| w.client);
    if crate::kern::host().is_some() {
        return pm_post(Some(pm), 0, cm, c as usize, m.lp);
    }
    // Before all input that waits, as Windows' posted messages are: in
    // PM's queue it would come after the key's release and the next keys
    // (winit wants to see it when the key is pressed, and drops one that
    // comes later).
    u().ready.push((tid(), QMsg { hwnd: pm, msg: POSTED | cm as u32, mp1: c, mp2: m.lp as u32, time: m.time, x: m.x, y: screen_size().1 - 1 - m.y, reserved: 0 }));
    true
}

/// DispatchMessage(A or W).
pub fn dispatch(m: &Msg, wide: bool) -> usize {
    let (h, msg) = (hw(m.hwnd), m.msg as u16);
    // A timer's procedure gets WM_TIMER itself.
    if msg == W_TIMER && m.lp != 0 {
        let t = unsafe { WinGetCurrentTime(queue().hab) };
        return call_proc4(m.lp, h as usize, W_TIMER as usize, m.wp, t as usize);
    }
    if wnd(h).is_none() {
        return 0;
    }
    let last = u().last.filter(|&(lh, lm, _)| lh == h && lm == msg);
    match last {
        Some((_, _, q)) => {
            u().inflight.push(InFlight { hwnd: h, msg, q });
            let r = deliver(h, msg, m.wp, m.lp, wide);
            u().inflight.pop();
            r
        }
        None => deliver(h, msg, m.wp, m.lp, wide),
    }
}

/// The window that gets a disabled child window's mouse input: the
/// nearest enabled one it is in; None when a top-level window is
/// disabled.
fn enabled_ancestor(h: u16) -> Option<u16> {
    let mut cur = h;
    let mut best = h;
    let mut chain_ok = true;
    for _ in 0..32 {
        let w = wnd(cur)?;
        if w.style & WS_DISABLED != 0 {
            chain_ok = false;
        } else if !chain_ok {
            best = cur;
            chain_ok = true;
        }
        if w.style & WS_CHILD == 0 || w.parent == 0 {
            break;
        }
        cur = w.parent;
    }
    chain_ok.then_some(best)
}

/// A client area that changed height: its children keep their distance
/// from its top, as on Windows (PM keeps them where they are from the
/// bottom).
fn keep_children_at_top(h: u16, old: i32, new: i32) {
    let dy = new - old;
    if dy == 0 {
        return;
    }
    for c in children(h) {
        let Some(f) = wnd(c).map(|w| w.frame) else { continue };
        let mut swp = Swp::default();
        unsafe {
            WinQueryWindowPos(f, &mut swp);
            WinSetWindowPos(f, HWND_TOP, swp.x, swp.y + dy, 0, 0, SWP_MOVE);
        }
    }
}

/// PM's window procedure of the Windows windows' client areas.
extern "C" fn pm_wndproc(pmh: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let Some(h) = by_client(pmh).filter(|w| w.created).map(|w| w.hwnd) else {
        return unsafe { WinDefWindowProc(pmh, msg, mp1, mp2) };
    };
    // A PM program's DDE client looking for servers.
    if msg == 0x00a0 {
        return crate::dde::pm_initiate(h, pmh, mp1, mp2);
    }
    // A DDE message another process sent (WM_DDE_INITIATE, its ACK).
    if crate::kern::host().is_none() && crate::dde::is_w16x(msg) {
        let (m, wp, lp) = crate::dde::incoming(msg, mp1, mp2, None);
        return deliver(h, m, wp as usize, lp as usize, false) as u32;
    }
    // A message another thread (or process) sent.
    // WM_COPYDATA from another process (its data in shared memory).
    if msg == crate::foreign::XCOPY {
        return crate::foreign::receive_copydata(h, mp1 as usize, mp2);
    }
    if msg & 0xffff_0000 == XSEND_A || msg & 0xffff_0000 == XSEND_W {
        let Some((p, uni)) = wnd(h).map(|w| (w.proc_, w.unicode)) else { return 0 };
        return pm_sent(mp1, mp2, |wp, lp| call_conv(p, uni, h, msg as u16, wp, lp, msg & 0xffff_0000 == XSEND_W));
    }
    let q = QMsg { hwnd: pmh, msg, mp1, mp2, ..Default::default() };
    if (0x70..=0x79).contains(&msg) {
        if let Some(to) = enabled_ancestor(h).filter(|&a| a != h) {
            let Some(pm_to) = wnd(to).map(|w| w.client) else { return 0 };
            let mut p = PointL { x: mp1 as i16 as i32, y: (mp1 >> 16) as i16 as i32 };
            unsafe {
                WinMapWindowPoints(pmh, pm_to, &mut p, 1);
                return WinSendMsg(pm_to, msg, (p.y as u32 & 0xffff) << 16 | p.x as u32 & 0xffff, mp2);
            }
        }
    }
    match msg {
        // PM's accelerators make F1 WM_HELP, F10 the menu's key and
        // Alt+F5, F9, F10 and F11 the window's; Windows programs get the
        // keys (F10 steps in Visual Studio, Alt+F11 is Office's Visual
        // Basic), and DefWindowProc then sees to F10.
        0x004b if mp1 != 0 => {
            let m = unsafe { core::slice::from_raw_parts(mp1 as *const u32, 4) };
            let (alt, ctrl) = (m[2] & 0x0020 != 0, m[2] & 0x0010 != 0);
            if m[1] == 0x7a && m[2] & 0x0002 != 0 {
                match (m[3] >> 16) & 0xffff {
                    0x20 => return 0,
                    0x29 if !ctrl => return 0,
                    0x24 | 0x28 | 0x2a if alt && !ctrl => return 0,
                    _ => {}
                }
            }
            unsafe { WinDefWindowProc(pmh, msg, mp1, mp2) }
        }
        WM_SIZE => {
            let (cx, cy) = (mp2 as u16, (mp2 >> 16) as u16);
            keep_children_at_top(h, (mp1 >> 16) as u16 as i32, cy as i32);
            // DCs the program kept (a CS_OWNDC window's, used for good):
            // their top is the client's new top.
            gdi::client_resized(pmh, cy as i32);
            let cls = wnd(h).and_then(|w| u().classes.get(w.class)).map_or(0, |c| c.style);
            if cls & (CS_HREDRAW | CS_VREDRAW) != 0 {
                unsafe { WinInvalidateRect(pmh, core::ptr::null(), 0) };
            }
            let f = wnd(h).map_or(0, |w| w.frame);
            let mut swp = Swp::default();
            unsafe { WinQueryWindowPos(f, &mut swp) };
            let kind = if swp.fl & SWP_MINIMIZE != 0 { 1 } else if swp.fl & SWP_MAXIMIZE != 0 { 2 } else { 0 };
            // (Not before WM_CREATE.)
            if !wnd(h).is_some_and(|w| w.nc_create) {
                send_inflight(h, W_SIZE, kind, ((cy as u32) << 16 | cx as u32) as usize, q);
            }
            0
        }
        WM_MOVE => {
            let o = client_origin(h);
            if wnd(h).is_some_and(|w| w.moved_to != Some(o) && !w.nc_create) {
                if let Some(w) = wnd(h) {
                    w.moved_to = Some(o);
                }
                send_inflight(h, W_MOVE, 0, o as usize, q);
            }
            0
        }
        WM_ACTIVATE => {
            activate(h, mp1 & 0xffff != 0, mp2, q);
            0
        }
        WM_SETFOCUS => {
            let other = hwnd_of(mp1) as u32;
            if mp2 & 0xffff != 0 {
                send_inflight(h, W_SETFOCUS, other as usize, 0, q);
            } else {
                send_inflight(h, W_KILLFOCUS, other as usize, 0, q);
            }
            0
        }
        WM_CLOSE => {
            send_inflight(h, W_CLOSE, 0, 0, q);
            0
        }
        // A child window of one being destroyed (DestroyWindow tells the
        // window itself).
        WM_DESTROY => {
            if wnd(h).is_some_and(|w| w.destroying) {
            } else if going_with_parent(h) {
                // (WM_NCDESTROY comes from there, children first.)
                if let Some(w) = wnd(h) {
                    w.destroying = true;
                }
                send_inflight(h, W_DESTROY, 0, 0, q);
            } else {
                send_inflight(h, W_DESTROY, 0, 0, q);
                send(h, W_NCDESTROY, 0, 0);
                forget(h);
            }
            unsafe { WinDefWindowProc(pmh, msg, mp1, mp2) }
        }
        WM_ENABLE => 0,
        // BeginPaint erases (WM_ERASEBKGND).
        WM_ERASEBACKGROUND => 0,
        WM_COMMAND | WM_INITMENU | WM_MENUSELECT | WM_MENUEND => crate::menu::pm_message(h, msg, mp1, mp2),
        0x0036 | 0x0037 => match crate::mdi::owner_item(msg, mp2 as *mut u8).or_else(|| crate::menu::owner_item(h, msg, mp2 as *mut u8)) {
            Some(r) => r,
            None => unsafe { WinDefWindowProc(pmh, msg, mp1, mp2) },
        },
        WM_VSCROLL | WM_HSCROLL | WM_CONTROL => 0,
        _ => match translate_pm(h, &q) {
            Some((m, wp, lp)) => {
                let r = send_inflight(h, m, wp, lp, q);
                if (0x70..=0x7a).contains(&msg) { 1 } else { r as u32 }
            }
            None => unsafe { WinDefWindowProc(pmh, msg, mp1, mp2) },
        },
    }
}

/// DefWindowProc (A form): PM's default for a translated PM message,
/// Windows' for the rest.
pub fn def_window_proc(h: u16, m: u16, wp: usize, lp: usize) -> usize {
    let inflight = u().inflight.iter().rev().find(|f| f.hwnd == h && f.msg == m).copied();
    match m {
        W_NCHITTEST => return nc_hit(h, lp),
        // The mouse in a title bar or border of the program's own.
        W_NCLBUTTONDOWN => {
            match wp {
                HTCAPTION => send(h, W_SYSCOMMAND, 0xf010 | HTCAPTION, lp),
                10..=17 => send(h, W_SYSCOMMAND, 0xf000 | (wp - 9), lp),
                _ => 0,
            };
            return 0;
        }
        W_NCLBUTTONDBLCLK => {
            if wp == HTCAPTION && wnd(h).is_some_and(|w| w.style & WS_MAXIMIZEBOX != 0) {
                send(h, W_SYSCOMMAND, if is_zoomed(h) { 0xf120 } else { 0xf030 }, lp);
            }
            return 0;
        }
        W_NCMOUSEMOVE..=W_NCMBUTTONDBLCLK => return 0,
        W_NCCREATE => {
            // The window text, from CREATESTRUCT's lpszName.
            let name = crate::rdw(lp, crate::at(36, 56));
            if let (Some(w), Some(t)) = (wnd(h), far_str(name)) {
                if !t.starts_with(&[0xff]) {
                    w.text = t.to_vec();
                    crate::foreign::set_title(h, t);
                }
            }
            return 1;
        }
        W_NCCALCSIZE => {
            // The client rectangle: the window's less the standard
            // non-client parts.
            if lp != 0 {
                let i = std_insets(h);
                let r = read_rect(lp).unwrap_or_default();
                write_rect(lp, [r[0] + i[0], r[1] + i[1], (r[2] - i[2]).max(r[0] + i[0]), (r[3] - i[3]).max(r[1] + i[1])]);
            }
            return 0;
        }
        W_NCPAINT => return 0,
        W_NCACTIVATE => return 1,
        W_CLOSE => {
            destroy_window(h);
            return 0;
        }
        W_PAINT => {
            let hdc = begin_paint(h, 0);
            gdi::end_paint(hdc);
            return 0;
        }
        W_ERASEBKGND => {
            let Some(cls) = wnd(h).map(|w| w.class) else { return 0 };
            let br = u().classes.get(cls).map_or(0, |c| c.brush);
            if br == 0 {
                return 0;
            }
            let (cx, cy) = client_size(h);
            gdi::fill_rect(wp as u16, [0, 0, cx, cy], br as u16);
            return 1;
        }
        W_PRINTCLIENT => return 0,
        W_CTLCOLORMSGBOX..=W_CTLCOLORSTATIC => {
            let hdc = wp as u16;
            // Windows 3.x's dialogs and controls are the window's colours
            // (a Windows 3.x task's: WIN16 is the host); Win32's the
            // button face's.
            let win31 = crate::kern::host().is_some();
            let (bk, br) = match m {
                W_CTLCOLORSCROLLBAR => (gdi::COLOR_SCROLLBAR, gdi::COLOR_SCROLLBAR),
                W_CTLCOLOREDIT | W_CTLCOLORLISTBOX => (gdi::COLOR_WINDOW, gdi::COLOR_WINDOW),
                _ if win31 => (gdi::COLOR_WINDOW, gdi::COLOR_WINDOW),
                _ => (gdi::COLOR_BTNFACE, gdi::COLOR_BTNFACE),
            };
            let window_text = win31 || m == W_CTLCOLOREDIT || m == W_CTLCOLORLISTBOX;
            gdi::set_text_color(hdc, gdi::sys_color(if window_text { gdi::COLOR_WINDOWTEXT } else { gdi::COLOR_BTNTEXT }));
            gdi::set_bk_color(hdc, gdi::sys_color(bk));
            return gdi::sys_brush(br) as usize;
        }
        W_SETCURSOR => {
            if lp & 0xffff == 1 {
                let cur = wnd(h).and_then(|w| u().classes.get(w.class)).map_or(crate::icon::cursor_handle(32512), |c| c.cursor);
                if cur != 0 {
                    set_cursor(cur);
                    return 1;
                }
            }
            // A child window: the parent may set it.
            if let Some(p) = wnd(h).filter(|w| w.style & WS_CHILD != 0).map(|w| w.parent) {
                return send(p, W_SETCURSOR, wp, lp);
            }
            // The program's own border and title bar.
            let id = match lp & 0xffff {
                13 | 17 => 32642,
                14 | 16 => 32643,
                10 | 11 => 32644,
                12 | 15 => 32645,
                2..=21 => 32512,
                _ => return 0,
            };
            set_cursor(crate::icon::cursor_handle(id));
            return 1;
        }
        // A child asks its parent first; else MA_ACTIVATE.
        W_MOUSEACTIVATE => {
            if let Some(p) = wnd(h).filter(|w| w.style & WS_CHILD != 0 && w.parent != 0).map(|w| w.parent) {
                let r = send(p, W_MOUSEACTIVATE, wp, lp);
                if r != 0 {
                    return r;
                }
            }
            return 1;
        }
        W_QUERYENDSESSION => return 1,
        // Redrawing on again makes a hidden window visible, without
        // WM_SHOWWINDOW (Excel shows an embedded workbook's window so).
        // Off, the window goes on drawing: the screen is right later too.
        W_SETREDRAW => {
            if let Some(w) = wnd(h).filter(|w| wp != 0 && w.style & WS_VISIBLE == 0) {
                w.style |= WS_VISIBLE;
                let f = w.frame;
                unsafe { WinShowWindow(f, 1) };
                if wnd(h).is_some_and(|w| w.need_size) {
                    send_size_move(h);
                }
            }
            return 0;
        }
        W_SETTEXT => {
            let t = far_str(lp).unwrap_or(b"").to_vec();
            let Some(w) = wnd(h) else { return 0 };
            if w.framed {
                let s = z(&crate::kern::to_pm(&t));
                unsafe { WinSetWindowText(w.frame, s.as_ptr()) };
            }
            crate::foreign::set_title(h, &t);
            w.text = t;
            if w.nc & WS_CAPTION == WS_CAPTION && !w.framed {
                unsafe { WinInvalidateRect(w.frame, core::ptr::null(), 0) };
            }
            return 1;
        }
        W_GETTEXT => {
            let buf = lp as *mut u8;
            if buf.is_null() || wp == 0 {
                return 0;
            }
            let t = window_text(h);
            return crate::copy_out(&t, buf, wp as i32) as usize;
        }
        W_GETTEXTLENGTH => return window_text(h).len() as usize,
        W_SETICON => {
            let Some(w) = wnd(h) else { return 0 };
            return if wp == 0 { core::mem::replace(&mut w.icons.1, lp) } else { core::mem::replace(&mut w.icons.0, lp) };
        }
        W_GETICON => return wnd(h).map_or(0, |w| if wp == 0 { w.icons.1 } else { w.icons.0 }),
        W_SYSCOMMAND => {
            let f = wnd(top_level(h)).map_or(0, |w| w.frame);
            match wp & 0xfff0 {
                // (The low bits: from the mouse, and the edge.)
                0xf010 if wp & 0xf != 0 => track_frame(h, 0),
                0xf000 if (1..=8).contains(&(wp & 0xf)) => {
                    if wnd(h).is_some_and(|w| w.style & WS_THICKFRAME != 0) {
                        track_frame(h, [1, 4, 2, 3, 6, 8, 9, 12][(wp & 0xf) - 1]);
                    }
                }
                // With the keyboard: PM's own loop (WM_TRACKFRAME,
                // TF_SETPOINTERPOS; TF_MOVE).
                0xf000 | 0xf010 if f != 0 && !is_zoomed(h) => {
                    let sizes = wp & 0xfff0 == 0xf000;
                    if !sizes || !is_iconic(h) && wnd(h).is_some_and(|w| w.style & WS_THICKFRAME != 0) {
                        unsafe { WinSendMsg(f, WM_TRACKFRAME, if sizes { 0x10 } else { 0x1f }, 0) };
                    }
                }
                0xf060 => {
                    send(h, W_CLOSE, 0, 0);
                }
                0xf020 => unsafe {
                    WinSetWindowPos(f, 0, 0, 0, 0, 0, SWP_MINIMIZE);
                },
                0xf030 => unsafe {
                    WinSetWindowPos(f, 0, 0, 0, 0, 0, SWP_MAXIMIZE);
                },
                0xf120 => unsafe {
                    WinSetWindowPos(f, 0, 0, 0, 0, 0, SWP_RESTORE);
                },
                _ => {
                    if let Some(fl) = inflight.filter(|f| f.q.msg == WM_SYSCOMMAND) {
                        return unsafe { WinDefWindowProc(fl.q.hwnd, fl.q.msg, fl.q.mp1, fl.q.mp2) as usize };
                    }
                }
            }
            return 0;
        }
        // The system keys go to the top-level frame (Alt+letter and F10
        // open its menu, Alt+F4 closes it...).
        W_SYSKEYDOWN | W_SYSKEYUP => {
            if let Some(f) = inflight.filter(|f| f.q.msg == WM_CHAR) {
                let tf = wnd(top_level(h)).filter(|w| w.framed).map_or(0, |w| w.frame);
                // F10 alone: the menu bar (SC_APPMENU, from the keyboard).
                if tf != 0 && m == W_SYSKEYDOWN && wp == 0x79 && f.q.mp1 & 0x0038 == 0 {
                    return unsafe { WinSendMsg(tf, WM_SYSCOMMAND, 0x8006, 3) as usize };
                }
                if tf != 0 {
                    return unsafe { WinSendMsg(tf, WM_CHAR, f.q.mp1, f.q.mp2) as usize };
                }
            }
            return 0;
        }
        W_KEYDOWN | W_KEYUP | W_CHAR | W_SYSCHAR => {
            if !wnd(h).is_some_and(|w| w.framed) {
                return 0;
            }
        }
        W_CONTEXTMENU => {
            if let Some(p) = wnd(h).filter(|w| w.style & WS_CHILD != 0).map(|w| w.parent) {
                return send(p, m, wp, lp);
            }
            return 0;
        }
        // NF_QUERY (3): the window's own form, NFR_UNICODE (2) or
        // NFR_ANSI (1), as Windows' DefWindowProc answers.
        W_NOTIFYFORMAT if lp == 3 => return if wnd(h).is_some_and(|w| w.unicode) { 2 } else { 1 },
        W_GETFONT | W_GETDLGCODE | W_NOTIFYFORMAT => return 0,
        W_WINDOWPOSCHANGING | W_WINDOWPOSCHANGED | W_GETMINMAXINFO | W_ACTIVATEAPP => return 0,
        // A press whose window said MA_NOACTIVATE: PM's default would
        // activate the window.
        W_LBUTTONDOWN | W_RBUTTONDOWN | W_MBUTTONDOWN if u().no_activate == Some(h) => {
            u().no_activate = None;
            return 0;
        }
        // A child window's mouse buttons: nothing, as Windows' DefWindowProc
        // does. PM's default passes them on to the parent, which then saw
        // the press too (a VCL panel's speed button: the form took the
        // capture, and the button never had its release: TDBNavigator).
        0x201..=0x209 if wnd(h).is_some_and(|w| w.style & WS_CHILD != 0) => return 0,
        _ => {}
    }
    match inflight {
        Some(f) => unsafe { WinDefWindowProc(f.q.hwnd, f.q.msg, f.q.mp1, f.q.mp2) as usize },
        None => 0,
    }
}

/// BeginPaint: the DC (erased with WM_ERASEBKGND) and PAINTSTRUCT (hdc,
/// fErase, rcPaint, ...).
pub fn begin_paint(h: u16, ps: usize) -> u16 {
    let Some(c) = wnd(h).map(|w| w.client) else { return 0 };
    let mut rc = RectL::default();
    let hps = unsafe { WinBeginPaint(c, 0, &mut rc) };
    if hps == 0 {
        return 0;
    }
    // A window without WS_CLIPCHILDREN paints over its children: they
    // paint again after it.
    let invalid = rc.r > rc.l && rc.t > rc.b;
    if invalid && wnd(h).is_some_and(|w| w.style & WS_CLIPCHILDREN == 0) {
        for k in children(h) {
            let Some(f) = wnd(k).filter(|w| w.style & WS_VISIBLE != 0).map(|w| w.frame) else { continue };
            let mut swp = Swp::default();
            unsafe { WinQueryWindowPos(f, &mut swp) };
            let r = RectL { l: rc.l.max(swp.x) - swp.x, b: rc.b.max(swp.y) - swp.y, r: rc.r.min(swp.x + swp.cx) - swp.x, t: rc.t.min(swp.y + swp.cy) - swp.y };
            if r.l < r.r && r.b < r.t {
                unsafe { WinInvalidateRect(f, &r, 1) };
            }
        }
    }
    let ch = client_height(c);
    let hdc = own_dc(h).filter(|&d| gdi::begin_own_paint(d, hps)).unwrap_or_else(|| gdi::new_dc(hps, c, ch, gdi::DcKind::Paint));
    crate::caret::hide_for_paint(h);
    // Nothing invalid (an internal paint, or BeginPaint called out of the
    // blue): nothing to erase, and no message says so. winit's hidden
    // window asks for a paint after each message it gets but WM_PAINT.
    let erased = !invalid || send(h, W_ERASEBKGND, hdc as usize, 0) != 0;
    let mut more = RectL::default();
    if unsafe { WinQueryUpdateRect(c, &mut more) } != 0 && more.r > more.l && more.t > more.b {
        unsafe { WinValidateRect(c, core::ptr::null(), 0) };
        rc = RectL { l: rc.l.min(more.l), b: rc.b.min(more.b), r: rc.r.max(more.r), t: rc.t.max(more.t) };
    }
    if ps != 0 {
        unsafe { core::ptr::write_bytes(ps as *mut u8, 0, crate::at(64, 72)) };
        crate::wrw(ps, 0, hdc as usize);
        crate::wr32(ps, crate::W, !erased as u32);
        write_rect(ps + crate::W + 4, [rc.l, ch - rc.t, rc.r, ch - rc.b]);
    }
    hdc
}

/// The DC a built-in control's WM_PAINT brought in wParam (see
/// `note_paint`), for `begin_paint_rs`.
pub static PAINT_DC: Global<u16> = Global::new(0);

/// A built-in control's message: note the DC WM_PAINT may bring.
pub fn note_paint(m: u16, wp: usize) {
    if m == W_PAINT {
        *PAINT_DC.get() = if wp != 0 && wp <= 0xffff { wp as u16 } else { 0 };
    }
}

/// BeginPaint for the built-in controls: the DC (erased by the control
/// itself).
pub fn begin_paint_rs(h: u16) -> u16 {
    // WM_PAINT brought a DC (VCL's PaintHandler calls BeginPaint itself,
    // for a control with child controls, and has the control draw there):
    // draw on it; release_dc leaves it to its owner.
    let given = core::mem::take(PAINT_DC.get());
    if given != 0 && gdi::dc(given).is_some() {
        *gdi::BORROWED_DC.get() = given;
        return given;
    }
    let Some(c) = wnd(h).map(|w| w.client) else { return 0 };
    let mut rc = RectL::default();
    let hps = unsafe { WinBeginPaint(c, 0, &mut rc) };
    if hps == 0 {
        return 0;
    }
    crate::caret::hide_for_paint(h);
    gdi::new_dc(hps, c, client_height(c), gdi::DcKind::Paint)
}

// ---- Window and class values ----

/// Get/SetWindowLong: GWL_WNDPROC (-4), GWL_HINSTANCE (-6),
/// GWL_HWNDPARENT (-8), GWL_ID (-12), GWL_STYLE (-16), GWL_EXSTYLE
/// (-20), GWL_USERDATA (-21), or the window's extra bytes (DWLP_* of a
/// dialog are extra bytes too). Setting gives the old value.
pub fn window_value(h: u16, i: i32, set: Option<usize>, n: usize, wide: bool) -> usize {
    let Some(w) = wnd(h) else { return crate::fail(1400, 0) };
    match i {
        -4 => {
            let old = w.proc_;
            if let Some(v) = set {
                note_proc(old, w.unicode);
                // A procedure known already keeps its own form (putting
                // back an ANSI procedure with SetWindowLongW, as a
                // subclass undone does, leaves the window ANSI; Windows'
                // handles for procedures do the same).
                let form = proc_form(v).unwrap_or(wide && !is_native(v));
                let Some(w) = wnd(h) else { return old };
                w.proc_ = v;
                w.unicode = form;
            }
            return old;
        }
        -6 => {
            let old = w.hinst;
            if let Some(v) = set {
                w.hinst = v;
            }
            return old;
        }
        -8 => return w.parent as usize,
        -12 => {
            let old = w.id;
            if let Some(v) = set {
                w.id = v;
            }
            return old;
        }
        -21 => {
            let old = w.user_data;
            if let Some(v) = set {
                w.user_data = v;
            }
            return old;
        }
        -16 | -20 => {
            let style = if i == -16 { w.style } else { w.exstyle };
            let (old, Some(v)) = (style as usize, set) else { return style as usize };
            let (was, v) = (style, v as u32);
            if i == -20 {
                w.exstyle = v;
                return old;
            }
            w.style = v;
            if (was ^ v) & WS_CLIPCHILDREN != 0 {
                let c = w.client;
                unsafe { WinSetWindowBits(c, QWL_STYLE, pm_clip_children(v), crate::pm::WS_CLIPCHILDREN) };
            }
            if (was ^ v) & W_CLIPSIBLINGS != 0 && v & WS_CHILD != 0 {
                let f = w.frame;
                unsafe { WinSetWindowBits(f, QWL_STYLE, if v & W_CLIPSIBLINGS != 0 { WS_CLIPSIBLINGS } else { 0 }, WS_CLIPSIBLINGS) };
            }
            if (was ^ v) & WS_VISIBLE != 0 {
                let f = w.frame;
                unsafe { WinShowWindow(f, (v & WS_VISIBLE != 0) as u32) };
            }
            return old;
        }
        _ => {}
    }
    if i < 0 {
        return crate::fail(1413, 0); // ERROR_INVALID_INDEX
    }
    let i = i as usize;
    if i + n > w.extra.len() {
        return crate::fail(1413, 0);
    }
    let mut old = [0u8; crate::W];
    old[..n].copy_from_slice(&w.extra[i..i + n]);
    if let Some(v) = set {
        w.extra[i..i + n].copy_from_slice(&v.to_le_bytes()[..n]);
    }
    usize::from_le_bytes(old)
}

/// Get/SetClassLong: GCL_MENUNAME (-8), GCL_HBRBACKGROUND (-10),
/// GCL_HCURSOR (-12), GCL_HICON (-14), GCL_HMODULE (-16),
/// GCL_CBWNDEXTRA (-18), GCL_CBCLSEXTRA (-20), GCL_WNDPROC (-24),
/// GCL_STYLE (-26), GCW_ATOM (-32), GCL_HICONSM (-34), or the class's
/// extra bytes.
pub fn class_value(h: u16, i: i32, set: Option<usize>, n: usize) -> usize {
    let Some(ci) = wnd(h).map(|w| w.class) else { return crate::fail(1400, 0) };
    let c = &mut u().classes[ci];
    let address = match i {
        -16 => Some(&mut c.hinst),
        -24 => Some(&mut c.proc_),
        _ => None,
    };
    if let Some(f) = address {
        return core::mem::replace(f, set.unwrap_or(*f));
    }
    let field: Option<&mut u32> = match i {
        -10 => Some(&mut c.brush),
        -12 => Some(&mut c.cursor),
        -14 => Some(&mut c.icon),
        -18 => Some(&mut c.wnd_extra),
        -26 => Some(&mut c.style),
        -34 => Some(&mut c.icon_sm),
        _ => None,
    };
    if let Some(f) = field {
        let old = *f;
        if let Some(v) = set {
            *f = v as u32;
        }
        // A class with no small icon of its own has its icon's.
        return crate::handle(if i == -34 && old == 0 { crate::icon::small(c.icon) } else { old });
    }
    match i {
        -20 => return c.cls_extra.len() as usize,
        -32 => return c.atom as usize,
        -8 => return 0,
        _ => {}
    }
    if i < 0 {
        return crate::fail(1413, 0);
    }
    let i = i as usize;
    if i + n > c.cls_extra.len() {
        return crate::fail(1413, 0);
    }
    let mut old = [0u8; crate::W];
    old[..n].copy_from_slice(&c.cls_extra[i..i + n]);
    if let Some(v) = set {
        c.cls_extra[i..i + n].copy_from_slice(&v.to_le_bytes()[..n]);
    }
    usize::from_le_bytes(old)
}

/// GetSystemMetrics.
pub fn system_metric(i: i32) -> i32 {
    let q = |v| unsafe { WinQuerySysValue(HWND_DESKTOP, v) };
    match i {
        0 => q(SV_CXSCREEN),
        1 => q(SV_CYSCREEN),
        2 => q(SV_CXVSCROLL),
        3 => q(SV_CYHSCROLL),
        4 => q(SV_CYTITLEBAR),
        5 => q(SV_CXBORDER),
        6 => q(SV_CYBORDER),
        7 | 8 => q(SV_CXDLGFRAME),
        9 => q(SV_CYVSCROLLARROW),
        10 => q(SV_CXHSCROLLARROW),
        11 | 12 => 32,
        13 => q(SV_CXPOINTER),
        14 => q(SV_CYPOINTER),
        15 => q(SV_CYMENU),
        16 => q(SV_CXSCREEN),
        17 => q(SV_CYSCREEN) - q(SV_CYTITLEBAR),
        19 => 1,
        20 => q(SV_CYVSCROLLARROW),
        21 => q(SV_CXHSCROLLARROW),
        28 => 112,
        29 => 27,
        30 | 31 => q(SV_CYTITLEBAR),
        32 => q(SV_CXSIZEBORDER),
        33 => q(SV_CYSIZEBORDER),
        34 => 112,
        35 => 27,
        36 | 37 => 4,
        38 | 39 => 75,
        40 => 0,
        43 => 3,
        // SM_CXEDGE, SM_CYEDGE
        45 | 46 => 2,
        // SM_CXSMICON, SM_CYSMICON
        49 | 50 => 16,
        // SM_CYSMCAPTION, SM_CXSMSIZE, SM_CYSMSIZE
        51 => q(SV_CYTITLEBAR) - 4,
        52 | 53 => q(SV_CYTITLEBAR) - 6,
        // SM_CXMENUSIZE, SM_CYMENUSIZE
        54 | 55 => q(SV_CYMENU),
        // SM_CXMINIMIZED, SM_CYMINIMIZED
        57 => 160,
        58 => 24,
        // SM_CXMAXTRACK, SM_CYMAXTRACK, SM_CXMAXIMIZED, SM_CYMAXIMIZED
        59 | 61 => q(SV_CXSCREEN),
        60 | 62 => q(SV_CYSCREEN),
        // SM_MOUSEWHEELPRESENT: PM passes a wheel on when there is one.
        75 => 1,
        // SM_XVIRTUALSCREEN.. SM_CYVIRTUALSCREEN, SM_CMONITORS
        76 | 77 => 0,
        78 => q(SV_CXSCREEN),
        79 => q(SV_CYSCREEN),
        80 => 1,
        // SM_SAMEDISPLAYFORMAT
        81 => 1,
        _ => 0,
    }
}

// ---- Properties ----

pub fn set_prop(h: u16, name: Vec<u8>, v: usize) -> bool {
    let Some(w) = wnd(h) else { return false };
    let name = name.to_ascii_uppercase();
    match w.props.iter_mut().find(|p| p.0 == name) {
        Some(p) => p.1 = v,
        None => w.props.push((name, v)),
    }
    true
}

pub fn get_prop(h: u16, name: &[u8]) -> usize {
    let name = name.to_ascii_uppercase();
    wnd(h).and_then(|w| w.props.iter().find(|p| p.0 == name).map(|p| p.1)).unwrap_or(0)
}

pub fn remove_prop(h: u16, name: &[u8]) -> usize {
    let name = name.to_ascii_uppercase();
    let Some(w) = wnd(h) else { return 0 };
    match w.props.iter().position(|p| p.0 == name) {
        Some(i) => w.props.remove(i).1,
        None => 0,
    }
}

/// A property name argument: a string, or an atom (as "#atom").
pub fn prop_name(p: usize, wide: bool) -> Vec<u8> {
    if p >> 16 == 0 {
        return alloc::format!("#{}", p & 0xffff).into_bytes();
    }
    if wide { crate::wide_str(p).unwrap_or_default() } else { far_str(p).unwrap_or(b"").to_vec() }
}

// ---- Message boxes ----

/// MessageBox: PM's message box (on the console's standard error when
/// the program has no PM queue: a console program).
pub fn message_box(h: u16, text: &[u8], cap: &[u8], ty: u32) -> u32 {
    if queue().hmq == 0 {
        let mut v = Vec::new();
        v.extend_from_slice(b"\r\n[");
        v.extend_from_slice(cap);
        v.extend_from_slice(b"] ");
        v.extend_from_slice(text);
        v.extend_from_slice(b"\r\n");
        let mut n = 0;
        unsafe { os2::DosWrite(2, v.as_ptr(), v.len() as u32, &mut n) };
        return match ty & 0xf {
            3 | 4 => 6,
            2 => 3,
            5 => 4,
            _ => 1,
        };
    }
    // PM breaks the lines, at Windows' width (MB_RS2_WIN32).
    let t = z(text);
    let c = z(cap);
    let buttons = match ty & 0x0f {
        1 => 1,
        2 => 3,
        3 => 5,
        4 => 4,
        5 => 2,
        _ => 0,
    };
    let icon = match ty & 0xf0 {
        0x10 => 0x0040,
        0x20 => 0x0010,
        0x30 => 0x0020,
        0x40 => 0x0030,
        _ => 0,
    };
    let fl = buttons | icon | (ty & 0x0300) | if ty & 0x1000 != 0 { 0x1000 } else { 0 } | 0x4000 | 0x0001_0000;
    let owner = wnd(top_level(h)).map_or(0, |w| w.frame);
    let r = unsafe { WinMessageBox(HWND_DESKTOP, owner, t.as_ptr(), c.as_ptr(), 0, fl) };
    if r == 0xffff { 0 } else { r }
}

/// The handles of the class brush (an HBRUSH, or a COLOR_* index + 1).
pub fn read_rect_arg(p: usize) -> Option<[i32; 4]> {
    read_rect(p)
}
