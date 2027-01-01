//! The frame window (WC_FRAME) and its controls: title bar (WC_TITLEBAR),
//! system menu, min/max buttons, menu bar and scroll bars, laid out
//! around the client. Moving and sizing with the mouse.

use gpi::{Point, Rect};
use pmwin::track::{self, tf_edges, tf_flags, Limits};
use pmwin::{ws, HWND_DESKTOP};

use crate::ctl::{self, *};
use crate::draw::{self, Canvas};
use crate::lock::wndproc;
use crate::msg::{post, send, WinDefWindowProc};
use crate::state::{st, Drag, Frame};
use crate::win::{self, WinSetWindowPos, WinWindowFromID, WM_BUTTON1DOWN, WM_CHAR, WM_CLOSE, WM_PAINT, WM_SYSCOMMAND};
use crate::{accel, color, help, menu};

pub const FCF_TITLEBAR: u32 = 0x0001;
pub const FCF_SYSMENU: u32 = 0x0002;
pub const FCF_MENU: u32 = 0x0004;
pub const FCF_SIZEBORDER: u32 = 0x0008;
pub const FCF_MINBUTTON: u32 = 0x0010;
pub const FCF_MAXBUTTON: u32 = 0x0020;
pub const FCF_VERTSCROLL: u32 = 0x0040;
pub const FCF_HORZSCROLL: u32 = 0x0080;
pub const FCF_DLGBORDER: u32 = 0x0100;
pub const FCF_BORDER: u32 = 0x0200;
pub const FCF_SHELLPOSITION: u32 = 0x0400;
pub const FCF_TASKLIST: u32 = 0x0800;
const FS_TASKLIST: u32 = 0x0008;
const FS_DLGBORDER: u32 = 0x0080;
const FS_BORDER: u32 = 0x0100;
const FS_SIZEBORDER: u32 = 0x0800;
pub const FCF_ICON: u32 = 0x4000;
pub const FCF_ACCELTABLE: u32 = 0x8000;
pub const FCF_HIDEBUTTON: u32 = 0x0100_0000;

pub const FID_SYSMENU: u32 = 0x8002;
pub const FID_TITLEBAR: u32 = 0x8003;
pub const FID_MINMAX: u32 = 0x8004;
pub const FID_MENU: u32 = 0x8005;
pub const FID_VERTSCROLL: u32 = 0x8006;
pub const FID_HORZSCROLL: u32 = 0x8007;
pub const FID_CLIENT: u32 = 0x8008;

pub const SC_SIZE: u32 = 0x8000;
pub const SC_MOVE: u32 = 0x8001;
pub const SC_MINIMIZE: u32 = 0x8002;
pub const SC_MAXIMIZE: u32 = 0x8003;
pub const SC_CLOSE: u32 = 0x8004;
pub const SC_APPMENU: u32 = 0x8006;
pub const SC_SYSMENU: u32 = 0x8007;
pub const SC_RESTORE: u32 = 0x8008;
pub const SC_TASKMANAGER: u32 = 0x8011;
pub const SC_HIDE: u32 = 0x802a;

const WM_ACTIVATE: u32 = 0x000d;
pub const WM_SETBORDERSIZE: u32 = 0x0044;
/// The frame is to be moved or sized (mp1: TF_ flags).
pub const WM_TRACKFRAME: u32 = 0x0045;
pub const WM_QUERYTRACKINFO: u32 = 0x004c;
pub const WM_QUERYBORDERSIZE: u32 = 0x004d;
/// TF_SETPOINTERPOS: with the keyboard; TF_GRID, TF_ALLINBOUNDARY.
const TF_SETPOINTERPOS: u32 = 0x0010;
const TF_GRID: u32 = 0x0020;
const TF_ALLINBOUNDARY: u32 = 0x0080;
/// The modal loop a frame is moved and sized in (`state::modal_begin`).
pub const TRACKING: &str = "WM_TRACKFRAME";
pub const WM_MINMAXFRAME: u32 = 0x0046;
pub const WM_SETICON: u32 = 0x0047;
pub const WM_QUERYICON: u32 = 0x0048;
pub const WM_CALCFRAMERECT: u32 = 0x0053;
/// Posted to a minimized window viewer: mp1 = the frame, mp2 = 1 when
/// it was minimized, 0 when restored (rs2-private).
pub const WM_RS2_MINWINDOW: u32 = 0x0ff8;

pub const SWP_MINIMIZE: u32 = 0x0400;
pub const SWP_MAXIMIZE: u32 = 0x0800;
pub const SWP_RESTORE: u32 = 0x1000;
const TBM_SETHILITE: u32 = 0x01e3;
const TBM_QUERYHILITE: u32 = 0x01e4;

/// Height of a frame's title bar.
pub fn title_h() -> i32 {
    crate::scale::px(22)
}
/// Height of the menu bar.
pub fn menu_h() -> i32 {
    crate::scale::px(20)
}
/// Width of frame scroll bars.
pub fn scroll_w() -> i32 {
    crate::scale::px(16)
}

wndproc! {
    frame_entry => frame_proc;
    titlebar_entry => titlebar_proc;
}

pub fn fcf(h: u32) -> u32 {
    st().frames.get(&h).map_or(0, |f| f.fcf)
}

pub fn is_frame(h: u32) -> bool {
    st().frames.contains_key(&h)
}

/// Frame border width.
pub fn border(fcf: u32) -> i32 {
    if fcf & FCF_SIZEBORDER != 0 {
        crate::scale::px(4)
    } else if fcf & FCF_DLGBORDER != 0 {
        crate::scale::px(3)
    } else if fcf & FCF_BORDER != 0 {
        crate::scale::px(1)
    } else {
        0
    }
}

/// A frame's border (width, height), its own answer to
/// WM_QUERYBORDERSIZE, not asking a subclassed one.
pub fn border_of(h: u32) -> (i32, i32) {
    let Some(f) = st().frames.get(&h) else { return (0, 0) };
    let b = border(f.fcf);
    f.size_border.filter(|_| f.fcf & FCF_SIZEBORDER != 0).unwrap_or((b, b))
}

/// A frame's border as IBM's frame gets it: WM_QUERYBORDERSIZE (mp1 = a
/// WPOINT) to itself, so a program that subclassed the frame can have
/// another one, or none. Only a frame of the calling thread is asked.
fn asked_border(h: u32) -> (i32, i32) {
    let s = st();
    let own = s.desk.get(h).is_none_or(|w| w.proc_ == frame_entry as *const () as u32);
    let b = border_of(h);
    if own || s.is_server() || s.queue_of(h) != s.my_queue() {
        return b;
    }
    let mut p = [b.0, b.1];
    if send(h, WM_QUERYBORDERSIZE, p.as_mut_ptr() as u32, 0) == 0 {
        return b;
    }
    // (A WPOINT's fields are SHORTs, each with another for padding.)
    ((p[0] as i16 as i32).max(0), (p[1] as i16 as i32).max(0))
}

/// The FS_ bits of a frame's style for its create flags.
fn fs_border(fcf: u32) -> u32 {
    [(FCF_SIZEBORDER, FS_SIZEBORDER), (FCF_DLGBORDER, FS_DLGBORDER), (FCF_BORDER, FS_BORDER)].into_iter().filter(|b| fcf & b.0 != 0).fold(0, |a, b| a | b.1)
}

fn set_fs_border(h: u32, fcf: u32) {
    if let Some(w) = st().desk.get_mut(h) {
        w.style = w.style & !(FS_SIZEBORDER | FS_DLGBORDER | FS_BORDER) | fs_border(fcf);
    }
}

/// A program changed a window's style: a frame's border goes by the FS_
/// bits (seen at the next WM_UPDATEFRAME, as on OS/2).
pub fn style_changed(h: u32, was: u32, now: u32) {
    const FS: u32 = FS_SIZEBORDER | FS_DLGBORDER | FS_BORDER;
    if (was ^ now) & FS == 0 {
        return;
    }
    if let Some(f) = st().frames.get_mut(&h) {
        f.fcf &= !(FCF_SIZEBORDER | FCF_DLGBORDER | FCF_BORDER);
        for (fs, fcf) in [(FS_SIZEBORDER, FCF_SIZEBORDER), (FS_DLGBORDER, FCF_DLGBORDER), (FS_BORDER, FCF_BORDER)] {
            if now & fs != 0 {
                f.fcf |= fcf;
            }
        }
    }
}

/// WM_SETBORDERSIZE (mp1, mp2: width and height, at least a thin
/// border's): the sizing border's; the frame grows or shrinks around its
/// client. FALSE for a frame without a sizing border.
fn set_border_size(h: u32, cx: i32, cy: i32) -> u32 {
    let thin = border(FCF_BORDER);
    let new = (cx.max(thin), cy.max(thin));
    let Some(f) = st().frames.get_mut(&h) else { return 0 };
    let b = border(FCF_SIZEBORDER);
    let old = f.size_border.unwrap_or((b, b));
    if old == new {
        return 1;
    }
    f.size_border = Some(new);
    if f.fcf & FCF_SIZEBORDER == 0 {
        return 0;
    }
    let (dx, dy) = (new.0 - old.0, new.1 - old.1);
    if let Some(m) = f.min.as_mut() {
        let (x, y, w, t) = m.pos;
        m.pos = (x - dx, y - dy, w + 2 * dx, t + 2 * dy);
    } else if let Some((x, y, w, t)) = st().desk.get(h).map(|w| (w.x, w.y, w.cx, w.cy)) {
        WinSetWindowPos(h, 0, x - dx, y - dy, w + 2 * dx, t + 2 * dy, 0x0003);
        ctl::invalidate(h);
    }
    1
}

/// Create a frame window with its controls (and no client).
#[allow(clippy::too_many_arguments)]
pub fn create(parent: u32, style: u32, fcf: u32, title: &[u8], pos: Rect, owner: u32, id: u32, hmod: u32) -> u32 {
    create_class(b"#1", parent, style, fcf, title, pos, owner, id, hmod, 0)
}

/// Whether windows of a class are frames: WC_FRAME, or a class an
/// application registered with the frame's window procedure (from
/// WinQueryClassInfo; EPM's edit frames are such a class).
pub fn is_frame_class(class: &[u8]) -> bool {
    class == b"#1" || st().class(class).is_some_and(|c| c.proc_ == frame_entry as *const () as u32)
}

/// A frame of class `class` (see [`is_frame_class`]). As on OS/2, the
/// frame's window procedure makes it a frame when it gets WM_CREATE with
/// the FRAMECDATA (one is made here from `fcf` when `ctl` is 0), so a
/// class whose procedure passes WM_CREATE on to the frame's gets one too.
#[allow(clippy::too_many_arguments)]
pub fn create_class(class: &[u8], parent: u32, style: u32, fcf: u32, title: &[u8], pos: Rect, owner: u32, id: u32, hmod: u32, ctl: u32) -> u32 {
    let style = style | ws::CLIPCHILDREN | ws::CLIPSIBLINGS;
    // FRAMECDATA: USHORT cb, ULONG flCreateFlags, USHORT hmodResources,
    // USHORT idResources.
    let mut fcd = [0u8; 12];
    fcd[0..2].copy_from_slice(&12u16.to_le_bytes());
    fcd[2..6].copy_from_slice(&fcf.to_le_bytes());
    fcd[6..8].copy_from_slice(&(hmod as u16).to_le_bytes());
    fcd[8..10].copy_from_slice(&(id as u16).to_le_bytes());
    let ctl = if ctl == 0 { fcd.as_ptr() as u32 } else { ctl };
    let frame = win::create(parent, class, title, style & !ws::VISIBLE, pos, owner, id, ctl);
    if frame == 0 {
        return 0;
    }
    // A class whose procedure did not pass WM_CREATE on.
    if !st().frames.contains_key(&frame) {
        setup(frame, ctl);
    }
    frame
}

/// Make a window a frame (WM_CREATE in the frame's procedure): the
/// controls FRAMECDATA asks for, its icon, its switch list entry.
fn setup(frame: u32, fcd: u32) {
    let (fcf, hmod, id) = if fcd == 0 {
        (0, 0, 0)
    } else {
        let p = fcd as *const u8;
        unsafe { ((p.add(2) as *const u32).read_unaligned(), (p.add(6) as *const u16).read_unaligned() as u32, (p.add(8) as *const u16).read_unaligned() as u32) }
    };
    let id = if id == 0 { st().desk.get(frame).map_or(0, |w| w.id) } else { id };
    let title = st().desk.get(frame).map_or(alloc::vec::Vec::new(), |w| w.text.clone());
    // The frame styles (FS_*) give a frame made with WinCreateWindow its
    // border and its switch entry as the create flags do (the Open Class
    // library's frames have FS_SIZEBORDER | FS_TASKLIST).
    let style = st().desk.get(frame).map_or(0, |w| w.style);
    let mut fcf = fcf;
    if fcf & (FCF_SIZEBORDER | FCF_DLGBORDER | FCF_BORDER) == 0 {
        fcf |= if style & FS_SIZEBORDER != 0 {
            FCF_SIZEBORDER
        } else if style & FS_DLGBORDER != 0 {
            FCF_DLGBORDER
        } else if style & FS_BORDER != 0 {
            FCF_BORDER
        } else {
            0
        };
    }
    if style & FS_TASKLIST != 0 {
        fcf |= FCF_TASKLIST;
    }
    st().frames.insert(frame, Frame { fcf, client: 0, accel: 0, focus_save: 0, restore: None, icon: 0, min: None, icon_pos: None, help: 0, shell_pos: false, child_active: false, size_border: None });
    set_fs_border(frame, fcf);
    if fcf & FCF_ICON != 0 {
        let i = crate::pointer::WinLoadPointer(1, hmod, id);
        if let Some(f) = st().frames.get_mut(&frame) {
            f.icon = i;
        }
    }
    create_controls(frame, fcf, &title, hmod, id);
    layout(frame);
    if fcf & FCF_TASKLIST != 0 {
        crate::switch::add_frame(frame);
    }
}

/// The buttons a frame shows for its create flags: with the System
/// object's "Hide button" appearance (Rs2SetMinButtonType) a hide button
/// where a minimize button is asked for.
pub fn button_fcf(fcf: u32) -> u32 {
    if st().hide_buttons && fcf & FCF_MINBUTTON != 0 { (fcf & !FCF_MINBUTTON) | FCF_HIDEBUTTON } else { fcf }
}

fn create_controls(frame: u32, fcf: u32, title: &[u8], hmod: u32, id: u32) {
    let fcf = button_fcf(fcf);
    let vis = ws::VISIBLE;
    if fcf & FCF_TITLEBAR != 0 {
        win::create(frame, b"#9", title, vis, Rect::default(), frame, FID_TITLEBAR, 0);
    }
    if fcf & FCF_SYSMENU != 0 {
        menu::create_sysmenu(frame, fcf);
    }
    if fcf & (FCF_MINBUTTON | FCF_MAXBUTTON | FCF_HIDEBUTTON) != 0 {
        menu::create_minmax(frame, fcf);
    }
    if fcf & FCF_MENU != 0 {
        let m = menu::WinLoadMenu(frame, hmod, id);
        if m != 0 {
            if let Some(w) = st().desk.get_mut(m) {
                w.id = FID_MENU;
            }
        }
    }
    if fcf & FCF_ACCELTABLE != 0 {
        let a = accel::WinLoadAccelTable(1, hmod, id);
        if let Some(f) = st().frames.get_mut(&frame) {
            f.accel = a;
        }
    }
    if fcf & FCF_VERTSCROLL != 0 {
        win::create(frame, b"#8", b"", vis | 1, Rect::default(), frame, FID_VERTSCROLL, 0);
    }
    if fcf & FCF_HORZSCROLL != 0 {
        win::create(frame, b"#8", b"", vis, Rect::default(), frame, FID_HORZSCROLL, 0);
    }
}

pub const WM_FORMATFRAME: u32 = 0x0041;
pub const WM_QUERYFRAMECTLCOUNT: u32 = 0x0059;

/// SWP.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Swp {
    pub fl: u32,
    pub cy: i32,
    pub cx: i32,
    pub y: i32,
    pub x: i32,
    pub behind: u32,
    pub hwnd: u32,
    pub reserved: [u32; 2],
}

/// Where the frame's standard controls and its client go (frame
/// coordinates): the default WM_FORMATFRAME. The client last.
fn format(frame: u32) -> (alloc::vec::Vec<(u32, Rect)>, Rect) {
    let s = st();
    let mut out = alloc::vec::Vec::new();
    let Some(f) = s.frames.get(&frame) else { return (out, Rect::default()) };
    let _ = f;
    // The client is the child FID_CLIENT (its ID may be set after it was
    // made, as the Open Class library does).
    let client = WinWindowFromID(frame, FID_CLIENT);
    let (cx, cy) = s.desk.get(frame).map_or((0, 0), |w| (w.cx, w.cy));
    let (bx, by) = asked_border(frame);
    let (l, mut bot, mut r, mut top) = (bx, by, cx - bx, cy - by);
    let sys = WinWindowFromID(frame, FID_SYSMENU);
    let title = WinWindowFromID(frame, FID_TITLEBAR);
    let minmax = WinWindowFromID(frame, FID_MINMAX);
    if sys != 0 || title != 0 || minmax != 0 {
        let y = top - title_h();
        let mut tl = l;
        let mut tr = r;
        if sys != 0 {
            out.push((sys, Rect::new(l, y, l + title_h(), top)));
            tl += title_h();
        }
        if minmax != 0 {
            let n = menu::item_count(minmax).max(1);
            out.push((minmax, Rect::new(r - n * title_h(), y, r, top)));
            tr -= n * title_h();
        }
        if title != 0 {
            out.push((title, Rect::new(tl, y, tr, top)));
        }
        top = y;
    }
    // As IBM's FrameCalcFrameCoords: every child with a frame control's ID
    // is formatted, shown or not (formatting shows it; it hides one with
    // no room, as the menu of a frame still of size 0: the Open Watcom
    // GUI library puts its menu bar in so, and it never came back).
    let m = WinWindowFromID(frame, FID_MENU);
    if m != 0 {
        out.push((m, Rect::new(l, top - menu_h(), r, top)));
        top -= menu_h();
    }
    let vs = WinWindowFromID(frame, FID_VERTSCROLL);
    let hs = WinWindowFromID(frame, FID_HORZSCROLL);
    if hs != 0 {
        out.push((hs, Rect::new(l, bot, r - if vs != 0 { scroll_w() } else { 0 }, bot + scroll_w())));
        bot += scroll_w();
    }
    if vs != 0 {
        out.push((vs, Rect::new(r - scroll_w(), bot, r, top)));
        r -= scroll_w();
    }
    let rc = Rect::new(l, bot, r.max(l), top.max(bot));
    if client != 0 {
        out.push((client, rc));
    }
    (out, rc)
}

/// The SWP flags IBM's frame formatting gives a control: SWP_SIZE,
/// SWP_MOVE, SWP_SHOW and SWP_NOADJUST (4Bh), or SWP_SIZE, SWP_HIDE and
/// SWP_NOADJUST (51h) when it has no room. Formatting is what shows a
/// client made without WS_VISIBLE (Qt's): Qt Designer stayed blank, its
/// client never "showing".
fn format_fl(r: &Rect) -> u32 {
    if r.width() < 1 || r.height() < 1 { 0x51 } else { 0x4b }
}

/// WM_FORMATFRAME (mp1 = an SWP array, mp2 = PRECTL for the client
/// rectangle or 0): the default fills one SWP per standard control and
/// the client, and returns how many.
fn format_frame(frame: u32, swps: *mut Swp, prcl: *mut crate::gpiapi::RectL) -> u32 {
    let (v, rc) = format(frame);
    if !prcl.is_null() {
        unsafe { prcl.write_unaligned(crate::gpiapi::RectL::from(rc)) };
    }
    if swps.is_null() {
        return 0;
    }
    for (i, (h, r)) in v.iter().enumerate() {
        let swp = Swp { fl: format_fl(r), cy: r.height(), cx: r.width(), y: r.bottom, x: r.left, behind: 3, hwnd: *h, reserved: [0; 2] };
        unsafe { swps.add(i).write_unaligned(swp) };
    }
    v.len() as u32
}

/// Place the frame controls and the client. As on OS/2 the frame asks
/// its window procedure (WM_QUERYFRAMECTLCOUNT, WM_FORMATFRAME), so a
/// subclassed frame can add controls of its own and give the client
/// less room; the frame's own procedure, and frames of other threads,
/// are formatted directly.
pub fn layout(frame: u32) {
    let s = st();
    let Some(f) = s.frames.get(&frame) else { return };
    if f.min.is_some() {
        return;
    }
    let own = s.desk.get(frame).is_some_and(|w| w.proc_ == frame_entry as *const () as u32);
    // A subclassed frame of another thread formats itself, in its own
    // thread (its WM_FORMATFRAME may be in another process, as OWL's for
    // its floating palettes, which the PM server sizes).
    if !own && s.queue_of(frame) != s.my_queue() {
        post(frame, WM_UPDATEFRAME, 0, 0);
        return;
    }
    let placed: alloc::vec::Vec<(u32, Rect, u32)> = if own {
        format(frame).0.into_iter().map(|(h, r)| (h, r, format_fl(&r))).collect()
    } else {
        let n = (send(frame, WM_QUERYFRAMECTLCOUNT, 0, 0) as usize).clamp(1, 64) + 1;
        let mut swps = alloc::vec![Swp::default(); n];
        let mut rc = crate::gpiapi::RectL { left: 0, bottom: 0, right: 0, top: 0 };
        let got = send(frame, WM_FORMATFRAME, swps.as_mut_ptr() as u32, &mut rc as *mut _ as u32) as usize;
        swps.iter()
            .take(got.min(n))
            .filter(|w| w.fl & 0x001b != 0 && w.hwnd != 0)
            .map(|w| (w.hwnd, Rect::new(w.x, w.y, w.x + w.cx.max(0), w.y + w.cy.max(0)), w.fl))
            .collect()
    };
    for (h, r, fl) in placed {
        if st().desk.get(h).is_some_and(|w| w.parent == frame) {
            place(h, r, fl);
            // SWP_SHOW, SWP_HIDE.
            if fl & 0x0018 != 0 {
                win::show(h, fl & 0x0008 != 0);
            }
        }
    }
}

/// What the frame controls take from each side of a frame (left,
/// bottom, right, top), as `layout` places them.
pub fn insets(frame: u32) -> (i32, i32, i32, i32) {
    let (b, by) = asked_border(frame);
    let (mut bot, mut r, mut top) = (by, b, by);
    if [FID_SYSMENU, FID_TITLEBAR, FID_MINMAX].into_iter().any(|id| WinWindowFromID(frame, id) != 0) {
        top += title_h();
    }
    if WinWindowFromID(frame, FID_MENU) != 0 {
        top += menu_h();
    }
    if WinWindowFromID(frame, FID_HORZSCROLL) != 0 {
        bot += scroll_w();
    }
    if WinWindowFromID(frame, FID_VERTSCROLL) != 0 {
        r += scroll_w();
    }
    (b, bot, r, top)
}

/// WM_CALCFRAMERECT (mp1 = PRECTL, mp2 = fClient): the client rectangle
/// for a frame rectangle (fClient TRUE), or the frame rectangle for a
/// client rectangle; TRUE when the result is not empty.
fn calc_frame_rect(frame: u32, prcl: *mut crate::gpiapi::RectL, client: bool) -> u32 {
    if prcl.is_null() {
        return 0;
    }
    let (l, b, r, t) = insets(frame);
    let k = if client { 1 } else { -1 };
    let mut rc = unsafe { prcl.read_unaligned() };
    rc.left += k * l;
    rc.bottom += k * b;
    rc.right -= k * r;
    rc.top -= k * t;
    unsafe { prcl.write_unaligned(rc) };
    (rc.right > rc.left && rc.top > rc.bottom) as u32
}

/// WinCalcFrameRect(hwndFrame, prcl, fClient): WM_CALCFRAMERECT to the
/// frame (as IBM's PMWIN does, so subclassed frames answer themselves).
#[unsafe(no_mangle)]
pub extern "C" fn WinCalcFrameRect(h: u32, prcl: *mut crate::gpiapi::RectL, client: u32) -> u32 {
    if !st().desk.exists(h) {
        return 0;
    }
    send(h, WM_CALCFRAMERECT, prcl as u32, client)
}

/// Move/size a frame control (WM_SIZE when the size changes). As IBM's
/// WinSetMultWindowPos (FrameSizeChanged places the controls so), a
/// control whose SWP lacks SWP_NOADJUST is asked first
/// (WM_ADJUSTWINDOWPOS) and may change it. The standard controls' SWPs
/// have it (Win32FormatFrame: 0x4b); a program's own WM_FORMATFRAME may
/// leave it out: EPM's tool bar (UCMenus) posts itself WM_SIZE with the
/// size it is given there, and kept an old, smaller one otherwise.
fn place(h: u32, r: Rect, fl: u32) {
    const SWP_NOADJUST: u32 = 0x0040;
    let Some(w) = st().desk.get(h) else { return };
    if (w.x, w.y, w.cx, w.cy) == (r.left, r.bottom, r.width(), r.height()) {
        return;
    }
    let r = if fl & SWP_NOADJUST == 0 {
        let mut swp: [u32; 9] = [fl, r.height() as u32, r.width() as u32, r.bottom as u32, r.left as u32, 0, h, 0, 0];
        send(h, win::WM_ADJUSTWINDOWPOS, swp.as_mut_ptr() as u32, 0);
        let (cy, cx, y, x) = (swp[1] as i32, swp[2] as i32, swp[3] as i32, swp[4] as i32);
        Rect::new(x, y, x + cx.max(0), y + cy.max(0))
    } else {
        r
    };
    let Some(w) = st().desk.get(h) else { return };
    if (w.x, w.y, w.cx, w.cy) == (r.left, r.bottom, r.width(), r.height()) {
        return;
    }
    let (old, at) = ((w.cx, w.cy), (w.x, w.y));
    st().desk.set_pos(h, r.left, r.bottom, r.width(), r.height());
    if old != (r.width(), r.height()) {
        send(h, win::WM_SIZE, mp(old.0 as u32, old.1 as u32), mp(r.width() as u32, r.height() as u32));
    }
    // WM_MOVE once the frame has been placed (not while WinCreateStdWindow
    // builds it: OS/2's Solitaire asks where its frame is on WM_MOVE, by a
    // handle it only has when WinCreateStdWindow returns).
    let placed = ctl::parent(h);
    if at != (r.left, r.bottom) && st().desk.get(placed).is_some_and(|f| f.cx > 0 || f.cy > 0) {
        win::moved(h);
    }
    // As PM's WinSetMultWindowPos does: Mozilla's windows follow their
    // size by WM_WINDOWPOSCHANGED (mp1 the new and the old SWP).
    let fl = 0x0003; // SWP_SIZE | SWP_MOVE
    let pair: [u32; 18] = [
        fl, r.height() as u32, r.width() as u32, r.bottom as u32, r.left as u32, 0, h, 0, 0,
        fl, old.1 as u32, old.0 as u32, at.1 as u32, at.0 as u32, 0, h, 0, 0,
    ];
    send(h, win::WM_WINDOWPOSCHANGED, pair.as_ptr() as u32, 0);
}

/// Client rectangle of a frame, in frame coordinates.
#[allow(dead_code)]
pub fn client_rect(frame: u32) -> Rect {
    let client = st().frames.get(&frame).map_or(0, |f| f.client);
    match st().desk.get(client) {
        Some(w) => Rect::new(w.x, w.y, w.x + w.cx, w.y + w.cy),
        None => {
            let (cx, cy) = ctl::size(frame);
            let (bx, by) = asked_border(frame);
            Rect::new(bx, by, cx - bx, cy - by)
        }
    }
}

fn paint(h: u32) {
    let active = st().active == h;
    if is_minimized(h) {
        let (icon, title) = (icon(h), title_of(h));
        draw::paint(h, |c: &mut Canvas| draw_minimized(c, icon, &title, active));
        return;
    }
    let b = asked_border(h);
    draw::paint(h, |c: &mut Canvas| draw_frame(c, b, active));
}

/// The frame's icon (0: none).
pub fn icon(h: u32) -> u32 {
    st().frames.get(&h).map_or(0, |f| f.icon)
}

/// The text a frame shows as its title.
pub fn title_of(h: u32) -> alloc::vec::Vec<u8> {
    let tb = WinWindowFromID(h, FID_TITLEBAR);
    ctl::text(if tb != 0 { tb } else { h })
}

pub fn is_minimized(h: u32) -> bool {
    ctl::style(h) & ws::MINIMIZED != 0
}

/// A minimized frame on the desktop: its icon (the application icon if
/// it has none) with the title below, highlighted while active.
pub fn draw_minimized(c: &mut Canvas, icon: u32, title: &[u8], active: bool) {
    let r = c.rect();
    c.fill(r, color::sys(color::SYSCLR_BACKGROUND));
    let n = crate::pointer::icon_size();
    let ir = Rect::new(r.left, r.top - n - 2, r.right, r.top - 2);
    let icon = if icon != 0 && crate::pointer::get(icon).is_some() { icon } else { crate::pointer::system(pmwin::sysptr::SPTR_APPICON) };
    crate::pointer::draw_in(c, ir, icon, false, false);
    let f = draw::font();
    let mut lines = draw::wrap(title, r.width());
    lines.truncate(2);
    let tw = lines.iter().map(|l| draw::text_width(l)).max().unwrap_or(0);
    let th = lines.len() as i32 * f.height;
    let top = ir.bottom - 2;
    let tr = Rect::new(r.left + (r.width() - tw) / 2 - 2, top - th, r.left + (r.width() + tw) / 2 + 2, top);
    if active {
        c.fill(tr, draw::hilite());
    }
    let fg = if active { draw::hilite_text() } else { 0xffffff };
    c.text_in(Rect::new(r.left, top - th, r.right, top), &lines.join(&b'\n'), fg, draw::DT_CENTER | draw::DT_WORDBREAK);
}

/// Enable the system menu's items for the frame's state.
fn sysmenu_state(h: u32) {
    let st_ = ctl::style(h);
    let (min, max) = (st_ & ws::MINIMIZED != 0, st_ & ws::MAXIMIZED != 0);
    let f = button_fcf(fcf(h));
    let sys = WinWindowFromID(h, FID_SYSMENU);
    menu::enable_item(sys, SC_RESTORE, min || max);
    menu::enable_item(sys, SC_MINIMIZE, !min && f & FCF_MINBUTTON != 0);
    menu::enable_item(sys, SC_MAXIMIZE, !max && f & FCF_MAXBUTTON != 0);
    menu::enable_item(sys, SC_MOVE, !max);
    menu::enable_item(sys, SC_SIZE, !min && !max && f & FCF_SIZEBORDER != 0);
}

/// WM_MINMAXFRAME to the frame (mp1 = the frame, mp2 = an SWP with the
/// new state); not from the PM server, which never waits for programs.
fn minmax_frame(h: u32, fl: u32, pos: (i32, i32, i32, i32)) {
    if st().is_server() {
        return;
    }
    let swp: [u32; 9] = [fl, pos.3 as u32, pos.2 as u32, pos.1 as u32, pos.0 as u32, 0, h, 0, 0];
    send(h, WM_MINMAXFRAME, h, swp.as_ptr() as u32);
}

/// Minimize a frame: its controls and client are hidden and it becomes
/// an icon with its title at the bottom of the desktop, or, when a
/// minimized window viewer is registered, it is hidden and the viewer
/// is told.
pub fn minimize(h: u32) {
    let s = st();
    if !s.frames.contains_key(&h) || is_minimized(h) {
        return;
    }
    let Some(w) = s.desk.get(h) else { return };
    let pos = (w.x, w.y, w.cx, w.cy);
    let was_max = w.style & ws::MAXIMIZED != 0;
    let kids: alloc::vec::Vec<u32> = w.children.iter().copied().filter(|&k| s.desk.get(k).is_some_and(|x| x.visible_style())).collect();
    // A frame inside another window (an MDI child) becomes an icon at
    // the bottom of its parent, never the minimized window viewer's.
    let child = is_child_frame(h);
    let viewer = !child && s.min_viewer != 0 && s.desk.exists(s.min_viewer);
    let slot = min_slot(h);
    let from = Rect::new(pos.0, pos.1, pos.0 + pos.2, pos.1 + pos.3);
    let mid = from.left + from.width() / 2;
    if !child {
        crate::animate::zoom(from, if viewer { Rect::new(mid - 16, 0, mid + 16, 32) } else { slot });
    }
    minmax_frame(h, SWP_MINIMIZE, (slot.left, slot.bottom, slot.width(), slot.height()));
    let s = st();
    for &k in &kids {
        s.desk.set_visible(k, false);
    }
    if let Some(f) = s.frames.get_mut(&h) {
        f.min = Some(crate::state::Minimized { pos, was_max, hidden: kids, viewer });
    }
    if let Some(w) = s.desk.get_mut(h) {
        w.style = (w.style & !ws::MAXIMIZED) | ws::MINIMIZED;
    }
    sysmenu_state(h);
    if viewer {
        win::show(h, false);
        // As IBM's FrameMinMax when the shell keeps it in the minimized
        // window viewer: an icon-sized window at (-32000, -32000), so a
        // program that shows it again (UltiMail starting minimized) does
        // not get a window-sized icon on the screen.
        st().desk.set_pos(h, -32000, -32000, slot.width(), slot.height());
        win::moved(h);
        let v = st().min_viewer;
        post(v, WM_RS2_MINWINDOW, h, 1);
    } else {
        st().desk.set_pos(h, slot.left, slot.bottom, slot.width(), slot.height());
        st().desk.to_bottom(h);
        if (pos.0, pos.1) != (slot.left, slot.bottom) {
            win::moved(h);
        }
        st().desk.invalidate(h, None, false);
        if st().active == h {
            st().active = 0;
            st().focus = 0;
            win::activate_next();
        }
    }
}

/// Hide a frame (the hide button, SC_HIDE): it zooms away to the
/// bottom of the screen when windows are animated.
pub fn hide(h: u32) {
    if let Some(w) = st().desk.get(h).filter(|w| w.visible_style()) {
        let from = Rect::new(w.x, w.y, w.x + w.cx, w.y + w.cy);
        let mid = from.left + from.width() / 2;
        crate::animate::zoom(from, Rect::new(mid - 16, 0, mid + 16, 32));
    }
    win::show(h, false);
}

/// Rs2SetMinButtonType(fHideButton, fHideWindow) (rs2-private): the
/// System object's Window page. With fHideButton frames show a hide
/// button where they ask for a minimize button (frames made from now on,
/// and the open ones); with fHideWindow minimizing hides the window
/// instead of minimizing it. Returns the previous flags (bit 0, bit 1).
#[unsafe(no_mangle)]
pub extern "C" fn Rs2SetMinButtonType(hide_button: u32, hide_window: u32) -> u32 {
    let s = st();
    let prev = s.hide_buttons as u32 | (s.min_hides as u32) << 1;
    let changed = s.hide_buttons != (hide_button != 0);
    s.hide_buttons = hide_button != 0;
    s.min_hides = hide_window != 0;
    if changed {
        // The open frames that ask for a minimize button get the buttons
        // anew.
        let frames: alloc::vec::Vec<u32> = st().frames.iter().filter(|(_, f)| f.fcf & FCF_MINBUTTON != 0).map(|(&h, _)| h).collect();
        for h in frames {
            let mm = WinWindowFromID(h, FID_MINMAX);
            if mm == 0 {
                continue;
            }
            let max = ctl::style(h) & ws::MAXIMIZED != 0;
            crate::win::WinDestroyWindow(mm);
            menu::create_minmax(h, button_fcf(fcf(h)));
            if max {
                menu::replace_id(WinWindowFromID(h, FID_MINMAX), SC_MAXIMIZE, SC_RESTORE);
            }
            let sys = WinWindowFromID(h, FID_SYSMENU);
            menu::enable_item(sys, SC_HIDE, button_fcf(fcf(h)) & FCF_HIDEBUTTON != 0);
            sysmenu_state(h);
            layout(h);
            st().desk.invalidate(h, None, true);
        }
    }
    prev
}

/// Where a minimized or maximized frame goes when it is restored (the
/// window words QWS_XRESTORE... of IBM's frame).
pub fn set_restore_pos(h: u32, r: (i32, i32, i32, i32)) {
    let Some(f) = st().frames.get_mut(&h) else { return };
    if let Some(m) = f.min.as_mut() {
        m.pos = r;
    } else {
        f.restore = Some(r);
    }
}

/// Restore a minimized frame (or a maximized one).
pub fn restore(h: u32) {
    if !is_minimized(h) {
        maximize(h, false);
        return;
    }
    let Some(m) = st().frames.get_mut(&h).and_then(|f| f.min.take()) else { return };
    let to = Rect::new(m.pos.0, m.pos.1, m.pos.0 + m.pos.2, m.pos.1 + m.pos.3);
    let from = match st().desk.get(h) {
        Some(w) if !m.viewer => Rect::new(w.x, w.y, w.x + w.cx, w.y + w.cy),
        _ => Rect::new(to.left + to.width() / 2 - 16, 0, to.left + to.width() / 2 + 16, 32),
    };
    if !is_child_frame(h) {
        crate::animate::zoom(from, to);
    }
    if !m.viewer {
        let cur = st().desk.get(h).map(|w| (w.x, w.y));
        if let Some(f) = st().frames.get_mut(&h) {
            f.icon_pos = cur;
        }
    }
    minmax_frame(h, SWP_RESTORE, m.pos);
    if let Some(w) = st().desk.get_mut(h) {
        w.style &= !ws::MINIMIZED;
        if m.was_max {
            w.style |= ws::MAXIMIZED;
        }
    }
    let s = st();
    for &k in &m.hidden {
        if s.desk.exists(k) {
            s.desk.set_visible(k, true);
        }
    }
    let (x, y, cx, cy) = m.pos;
    let at = s.desk.get(h).map(|w| (w.x, w.y));
    s.desk.set_pos(h, x, y, cx, cy);
    layout(h);
    if at != Some((x, y)) {
        win::moved(h);
    }
    sysmenu_state(h);
    win::show(h, true);
    st().desk.invalidate(h, None, true);
    win::activate(h);
    if m.viewer {
        let v = st().min_viewer;
        post(v, WM_RS2_MINWINDOW, h, 0);
    }
}

/// The frame's background and border.
pub fn draw_frame(c: &mut Canvas, (bx, by): (i32, i32), active: bool) {
    let r = c.rect();
    c.fill(r, draw::dialog_bg());
    if bx > 0 && by > 0 {
        c.frame(r, if active { draw::DARK } else { draw::shadow() });
    }
    if bx > 1 && by > 1 {
        let i = Rect::new(r.left + 1, r.bottom + 1, r.right - 1, r.top - 1);
        c.raised(i);
        let k = Rect::new(r.left + bx - 1, r.bottom + by - 1, r.right - bx + 1, r.top - by + 1);
        c.sunken(k);
    }
}

/// Maximize or restore a frame.
/// Where a frame goes when it is minimized: where it was last minimized,
/// else the first free place along the bottom.
fn min_slot(h: u32) -> Rect {
    let s = st();
    // A child frame's icons go along the bottom of its parent, among its
    // siblings' icons.
    let parent = ctl::parent(h);
    let child = is_child_frame(h);
    let (sw, sh) = if child { ctl::size(parent) } else { (s.surface.width, s.surface.height) };
    let s = st();
    let taken: alloc::vec::Vec<Rect> = s
        .frames
        .iter()
        .filter(|&(&f, x)| f != h && x.min.as_ref().is_some_and(|m| !m.viewer) && ctl::parent(f) == parent)
        .filter_map(|(&f, _)| s.desk.get(f).map(|x| Rect::new(x.x, x.y, x.x + x.cx, x.y + x.cy)))
        .collect();
    match s.frames.get(&h).and_then(|f| f.icon_pos) {
        Some((x, y)) => Rect::new(x, y, x + pmwin::minimize::ICON_W, y + pmwin::minimize::ICON_H),
        None => pmwin::minimize::free_slot(&taken, sw, sh),
    }
}

/// Is `h` a frame inside another window (not the desktop's)?
fn is_child_frame(h: u32) -> bool {
    let p = ctl::parent(h);
    p != 0 && p != HWND_DESKTOP && p != pmwin::HWND_OBJECT
}

/// The desktop's work area (WinSetDesktopWorkArea; the screen without
/// one): x, y, cx, cy.
pub fn work_area() -> (i32, i32, i32, i32) {
    let s = st();
    let (w, h) = (s.surface.width, s.surface.height);
    match s.work {
        Some((l, b, r, t)) => {
            let (l, b, r, t) = (l.clamp(0, w), b.clamp(0, h), r.clamp(0, w), t.clamp(0, h));
            if r - l < 64 || t - b < 64 { (0, 0, w, h) } else { (l, b, r - l, t - b) }
        }
        None => (0, 0, w, h),
    }
}

/// The work area on the screen window `h` is (mostly) on.
pub fn work_area_of(h: u32) -> (i32, i32, i32, i32) {
    let (x, y, cx, cy) = work_area();
    let s = st();
    let Some(w) = s.desk.get(h) else { return (x, y, cx, cy) };
    // (A minimized one goes where it was.)
    let (wy, wh) = if w.style & ws::MINIMIZED != 0 { s.frames.get(&h).and_then(|f| f.restore).map_or((w.y, w.cy), |r| (r.1, r.3)) } else { (w.y, w.cy) };
    let r = s.screen_at(wy + wh / 2);
    let (b, t) = (y.max(r.bottom), (y + cy).min(r.top));
    if t - b < 64 { (r.left, r.bottom, r.width(), r.height()) } else { (x, b, cx, t - b) }
}

/// WinSetDesktopWorkArea(hwndDesktop, prcl) (PMWIN.1068, PMMERGE.5468;
/// later Toolkits): the part of the desktop maximized windows fill (a
/// bar such as the WarpCenter keeps the rest); NULL gives the whole
/// screen back. Frames that are maximized take the new area.
#[unsafe(no_mangle)]
pub extern "C" fn WinSetDesktopWorkArea(_desk: u32, r: *const i32) -> u32 {
    let new = if r.is_null() {
        None
    } else {
        let v = unsafe { [*r, *r.add(1), *r.add(2), *r.add(3)] };
        Some((v[0], v[1], v[2], v[3]))
    };
    let s = st();
    if s.work == new {
        return 1;
    }
    s.work = new;
    let maxed: alloc::vec::Vec<u32> = s
        .frames
        .keys()
        .copied()
        .filter(|&f| !is_child_frame(f) && s.desk.get(f).is_some_and(|w| w.style & ws::MAXIMIZED != 0))
        .collect();
    for f in maxed {
        let (x, y, cx, cy) = work_area_of(f);
        let (bx, by) = asked_border(f);
        WinSetWindowPos(f, 0, x - bx, y - by, cx + 2 * bx, cy + 2 * by, 0x0003);
    }
    1
}

/// WinQueryDesktopWorkArea(hwndDesktop, prcl) (PMWIN.1069,
/// PMMERGE.5469): the part of the desktop maximized windows fill
/// (Firefox asks for it).
#[unsafe(no_mangle)]
pub extern "C" fn WinQueryDesktopWorkArea(_desk: u32, r: *mut i32) -> u32 {
    if r.is_null() {
        return 0;
    }
    let (x, y, cx, cy) = work_area();
    unsafe {
        *r = x;
        *r.add(1) = y;
        *r.add(2) = x + cx;
        *r.add(3) = y + cy;
    }
    1
}

/// SWP fields: fl, cy, cx, y, x, hwndInsertBehind, hwnd.
fn put_swp(pswp: *mut u32, h: u32, (x, y, cx, cy): (i32, i32, i32, i32)) {
    unsafe {
        *pswp |= 0x0003;
        *pswp.add(1) = cy as u32;
        *pswp.add(2) = cx as u32;
        *pswp.add(3) = y as u32;
        *pswp.add(4) = x as u32;
        *pswp.add(6) = h;
    }
}

/// WinGetMaxPosition(hwnd, pswp): where a frame goes maximized: its
/// parent's area (the screen) with the sizing border outside (IBM's
/// XGetMaxPosition asks the frame for its border, WM_QUERYBORDERSIZE).
#[unsafe(no_mangle)]
pub extern "C" fn WinGetMaxPosition(h: u32, pswp: *mut u32) -> u32 {
    if pswp.is_null() || !st().desk.exists(h) {
        return 0;
    }
    let (bx, by) = asked_border(h);
    let parent = ctl::parent(h);
    let (x, y, cx, cy) = if parent == HWND_DESKTOP || parent == 0 { work_area_of(h) } else { (0, 0, ctl::size(parent).0, ctl::size(parent).1) };
    put_swp(pswp, h, (x - bx, y - by, cx + 2 * bx, cy + 2 * by));
    1
}

/// WinGetMinPosition(hwnd, pswp, pptl): where a frame goes minimized
/// (pptl, a position to start from, is not needed: the icons fill the
/// bottom from the left).
#[unsafe(no_mangle)]
pub extern "C" fn WinGetMinPosition(h: u32, pswp: *mut u32, _pptl: *const i32) -> u32 {
    if pswp.is_null() || !st().desk.exists(h) {
        return 0;
    }
    let r = min_slot(h);
    put_swp(pswp, h, (r.left, r.bottom, r.width(), r.height()));
    1
}

/// WinCreateFrameControls(hwndFrame, pfcdata, pszTitle): the standard
/// frame controls FRAMECDATA's create flags ask for, on a frame window
/// (made with WinCreateWindow, say).
#[unsafe(no_mangle)]
pub extern "C" fn WinCreateFrameControls(h: u32, fcd: *const u8, title: *const u8) -> u32 {
    if fcd.is_null() || !st().desk.exists(h) {
        return 0;
    }
    let (fcf, hmod, id) = unsafe { ((fcd.add(2) as *const u32).read_unaligned(), (fcd.add(6) as *const u16).read_unaligned() as u32, (fcd.add(8) as *const u16).read_unaligned() as u32) };
    let title = ctl::cstr(title);
    if !st().frames.contains_key(&h) {
        st().frames.insert(h, Frame { fcf, client: 0, accel: 0, focus_save: 0, restore: None, icon: 0, min: None, icon_pos: None, help: 0, shell_pos: false, child_active: false, size_border: None });
    } else if let Some(f) = st().frames.get_mut(&h) {
        f.fcf |= fcf;
    }
    create_controls(h, fcf, &title, hmod, id);
    layout(h);
    1
}

/// Rs2WinStartDrag(hwnd, pptl) (PMWIN 9046, rs2's own): with button 1
/// down, the window gets the capture until it is up, and its program
/// moves or sizes it by what Rs2WinDragPoint says (W32USER, whose
/// programs have a say in each step). pptl gets where the button was
/// pressed (desktop coordinates). FALSE when it is up already or the
/// window is maximized. pptl 0 ends a drag.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinStartDrag(h: u32, pptl: *mut crate::gpiapi::PointL) -> u32 {
    let s = st();
    if pptl.is_null() {
        if s.drag.as_ref().is_some_and(|d| d.hwnd == h && d.program) {
            s.drag = None;
            s.capture = 0;
        }
        s.drag_up = None;
        return 1;
    }
    if h == HWND_DESKTOP || !s.desk.exists(h) || s.buttons & 1 == 0 || s.drag.is_some() {
        return 0;
    }
    if s.desk.get(h).is_none_or(|w| w.style & ws::MAXIMIZED != 0) {
        return 0;
    }
    let ptr = s.pointer;
    let p = s.my_queue_mut().map_or(ptr, |q| q.msg_pos);
    s.drag = Some(Drag { hwnd: h, start: p, orig: (0, 0, 0, 0), edges: 0, limits: Limits::NONE, button: 1, program: true });
    s.drag_up = None;
    s.capture = h;
    unsafe { pptl.write_unaligned(crate::gpiapi::PointL { x: p.x, y: p.y }) };
    1
}

/// Rs2WinDragPoint(hwnd, pptl) (PMWIN 9048, rs2's own): where the pointer
/// is in a drag of Rs2WinStartDrag's: 1 while it goes on, 2 once at its
/// end (where the button came up), 0 when there is none (any more).
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinDragPoint(h: u32, pptl: *mut crate::gpiapi::PointL) -> u32 {
    let s = st();
    let (r, p) = if s.drag.as_ref().is_some_and(|d| d.hwnd == h && d.program) {
        (1, s.pointer)
    } else if let Some((_, p)) = s.drag_up.take_if(|d| d.0 == h) {
        (2, p)
    } else {
        return 0;
    };
    unsafe { pptl.write_unaligned(crate::gpiapi::PointL { x: p.x, y: p.y }) };
    r
}

/// Rs2WinDragOutline(prcl) (PMWIN 9049, rs2's own): the outline that
/// stands for a window being moved or sized without full window drag, at
/// a rectangle of the desktop (0: taken away). FALSE, and nothing shown,
/// with full window drag on: the window itself follows then.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinDragOutline(prcl: *const crate::gpiapi::RectL) -> u32 {
    if prcl.is_null() {
        crate::access::outline(None);
        return 1;
    }
    if crate::access::full_drag() {
        return 0;
    }
    let r = unsafe { prcl.read_unaligned() };
    crate::access::outline(Some((r.left, r.bottom, r.right - r.left, r.top - r.bottom)));
    1
}

/// Rs2WinSetFrameFlags(hwnd, fcf) (PMWIN 9047, rs2's own): give a frame
/// the border and buttons of other create flags, and the title bar,
/// system menu and buttons it lacks (a Windows program changed its
/// window's style). A title bar and a system menu no longer asked for
/// stay, for the frame's owner to leave out of WM_FORMATFRAME: the
/// program's changes to the system menu are kept so.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2WinSetFrameFlags(h: u32, flags: u32) -> u32 {
    const BUTTONS: u32 = FCF_MINBUTTON | FCF_MAXBUTTON;
    const MASK: u32 = FCF_TITLEBAR | FCF_SYSMENU | BUTTONS | FCF_SIZEBORDER | FCF_DLGBORDER | FCF_BORDER;
    let Some(f) = st().frames.get_mut(&h) else { return 0 };
    let was = f.fcf;
    let now = was & !MASK | flags & MASK;
    f.fcf = now;
    if was == now {
        return 1;
    }
    set_fs_border(h, now);
    let mut make = 0;
    if now & FCF_TITLEBAR != 0 && WinWindowFromID(h, FID_TITLEBAR) == 0 {
        make |= FCF_TITLEBAR;
    }
    if now & FCF_SYSMENU != 0 && WinWindowFromID(h, FID_SYSMENU) == 0 {
        make |= FCF_SYSMENU | now & FCF_SIZEBORDER;
    }
    let mm = WinWindowFromID(h, FID_MINMAX);
    if (was ^ now) & BUTTONS != 0 || mm == 0 {
        if mm != 0 {
            win::WinDestroyWindow(mm);
        }
        make |= now & BUTTONS;
    }
    if make != 0 {
        let title = st().desk.get(h).map_or(alloc::vec::Vec::new(), |w| w.text.clone());
        create_controls(h, make, &title, 0, 0);
        let mm = WinWindowFromID(h, FID_MINMAX);
        if mm != 0 && ctl::style(h) & ws::MAXIMIZED != 0 {
            menu::replace_id(mm, SC_MAXIMIZE, SC_RESTORE);
        }
        let t = WinWindowFromID(h, FID_TITLEBAR);
        if t != 0 {
            send(t, TBM_SETHILITE, (st().active == h) as u32, 0);
        }
    }
    sysmenu_state(h);
    1
}

const TID_FLASHWINDOW: u32 = 0xfffd;

/// WinFlashWindow(hwnd, fFlash): the frame's title bar flashes (turns
/// active and inactive twice a second) until it is told to stop.
#[unsafe(no_mangle)]
pub extern "C" fn WinFlashWindow(h: u32, on: u32) -> u32 {
    if !st().frames.contains_key(&h) {
        return 0;
    }
    let tb = WinWindowFromID(h, FID_TITLEBAR);
    if on != 0 {
        crate::msg::WinStartTimer(0, h, TID_FLASHWINDOW, 500);
        if tb != 0 {
            send(tb, TBM_SETHILITE, (!title_active(tb)) as u32, 0);
        }
    } else {
        crate::msg::WinStopTimer(0, h, TID_FLASHWINDOW);
        if tb != 0 {
            send(tb, TBM_SETHILITE, 0, 0);
        }
    }
    1
}

pub fn maximize(h: u32, on: bool) {
    if on && is_minimized(h) {
        restore(h);
    }
    let s = st();
    let Some(w) = s.desk.get(h) else { return };
    let cur = (w.x, w.y, w.cx, w.cy);
    let (bx, by) = asked_border(h);
    // A frame inside another window fills that window.
    let child = is_child_frame(h);
    let (wx, wy, sw, sh) = if child { (0, 0, ctl::size(ctl::parent(h)).0, ctl::size(ctl::parent(h)).1) } else { work_area_of(h) };
    let s = st();
    let Some(f) = s.frames.get_mut(&h) else { return };
    let target = if on {
        if f.restore.is_none() {
            f.restore = Some(cur);
        }
        (wx - bx, wy - by, sw + 2 * bx, sh + 2 * by)
    } else {
        match f.restore.take() {
            Some(r) => r,
            None => return,
        }
    };
    if let Some(w) = st().desk.get_mut(h) {
        if on {
            w.style |= ws::MAXIMIZED;
        } else {
            w.style &= !ws::MAXIMIZED;
        }
    }
    if !child {
        crate::animate::zoom(Rect::new(cur.0, cur.1, cur.0 + cur.2, cur.1 + cur.3), Rect::new(target.0, target.1, target.0 + target.2, target.1 + target.3));
    }
    let mm = WinWindowFromID(h, FID_MINMAX);
    if on {
        menu::replace_id(mm, SC_MAXIMIZE, SC_RESTORE);
    } else {
        menu::replace_id(mm, SC_RESTORE, SC_MAXIMIZE);
    }
    sysmenu_state(h);
    WinSetWindowPos(h, 0, target.0, target.1, target.2, target.3, 0x0003);
}

/// Start moving (edges 0) or sizing a frame with the mouse, from the
/// position of the button press being processed. The PM server's input
/// thread does the tracking.
pub fn start_drag(h: u32, edges: u8) {
    let s = st();
    // Released already (the thread came late to the press).
    if s.buttons & 1 == 0 {
        return;
    }
    let ptr = s.pointer;
    let p = s.my_queue_mut().map_or(ptr, |q| q.msg_pos);
    start_drag_at(h, edges, p);
}

pub fn start_drag_at(h: u32, edges: u8, p: Point) {
    let s = st();
    let Some(w) = s.desk.get(h) else { return };
    if w.style & ws::MAXIMIZED != 0 {
        return;
    }
    s.drag = Some(Drag { hwnd: h, start: p, orig: (w.x, w.y, w.cx, w.cy), edges, limits: default_limits(h), button: 1, program: false });
    s.capture = h;
    // The tracking catches up with where the pointer is now.
    let (now, buttons) = (s.pointer, s.buttons);
    if now != p {
        track(now, buttons);
    }
}

/// Pointer motion during a move or size; ends when button 1 is up.
pub fn track(p: Point, buttons: u8) {
    let s = st();
    let Some(d) = s.drag.as_ref() else { return };
    let (h, e) = (d.hwnd, d.edges);
    if d.program {
        if buttons & 1 == 0 {
            s.drag = None;
            s.capture = 0;
            s.drag_up = Some((h, p));
        }
        return;
    }
    let up = buttons & d.button == 0;
    let (x, y, cx, cy) = d.orig;
    let r = track::step(Rect::new(x, y, x + cx, y + cy), e, (p.x - d.start.x, p.y - d.start.y), &d.limits);
    show_tracked(h, r, up);
    if up {
        // Only now: the program's loop (track_frame) goes on with the
        // window in its place.
        end_drag(h);
        post(h, 0, 0, 0);
    }
}

/// Put a frame being moved or sized at `r` (its parent's coordinates).
/// Without full window drag (the System object's Input page) an outline
/// goes there and the window follows at the end.
fn show_tracked(h: u32, r: Rect, end: bool) {
    if !crate::access::full_drag() {
        if !end {
            let parent = st().desk.get(h).map_or(HWND_DESKTOP, |w| w.parent);
            let o = st().desk.origin(parent);
            crate::access::outline(Some((r.left + o.x, r.bottom + o.y, r.width(), r.height())));
            return;
        }
        crate::access::outline(None);
    }
    let now = st().desk.get(h).map(|w| (w.x, w.y, w.cx, w.cy));
    if now.is_some_and(|n| n != (r.left, r.bottom, r.width(), r.height())) {
        WinSetWindowPos(h, 0, r.left, r.bottom, r.width(), r.height(), 0x0003);
    }
}

fn end_drag(h: u32) {
    let s = st();
    if s.drag.as_ref().is_some_and(|d| d.hwnd == h) {
        s.drag = None;
        if s.capture == h {
            s.capture = 0;
        }
    }
}

/// How far IBM's frame lets itself be sized (FrameQueryTrackInfo): with
/// a sizing border, 16 characters and the title bar at least.
fn min_track(h: u32, b: (i32, i32)) -> (i32, i32) {
    if fcf(h) & FCF_SIZEBORDER != 0 && !is_minimized(h) {
        (16 * crate::scale::px(8) + 2 * b.0, title_h() + 2 * b.1 - border(FCF_BORDER))
    } else {
        (0, 0)
    }
}

fn default_limits(h: u32) -> Limits {
    Limits { min: min_track(h, border_of(h)), ..Limits::NONE }
}

/// WM_QUERYTRACKINFO (mp1 = TF_ flags, mp2 = PTRACKINFO: cxBorder,
/// cyBorder, cxGrid, cyGrid, cxKeyboard, cyKeyboard, rclTrack,
/// rclBoundary, ptlMinTrackSize, ptlMaxTrackSize, fs), sent before the
/// frame is moved or sized: a program that subclassed the frame changes
/// the answer to give it other limits, FALSE keeps it where it is.
fn query_track_info(h: u32, tf: u32, pti: *mut [i32; 19]) -> u32 {
    if pti.is_null() || !st().desk.exists(h) {
        return 0;
    }
    let min = is_minimized(h);
    let b = asked_border(h);
    let thin = border(FCF_BORDER);
    let line = if min { (0, 0) } else { (b.0.max(thin), b.1.max(thin)) };
    let (minw, minh) = min_track(h, line);
    let s = st();
    let ptr = s.pointer;
    let p = s.my_queue_mut().map_or(ptr, |q| q.msg_pos);
    let o = s.desk.origin(h);
    let Some((x, y, cx, cy, parent)) = s.desk.get(h).map(|w| (w.x, w.y, w.cx, w.cy, w.parent)) else { return 0 };
    let (pw, ph) = ctl::size(parent);
    let mut bound = [0, 0, pw, ph];
    let mut fs = tf;
    // With the mouse the boundary is where the pointer can go.
    if tf & (TF_SETPOINTERPOS | 0x100) == 0 {
        let (px, py) = (p.x - o.x, p.y - o.y);
        bound = [-px, -py, pw + cx - px, ph + cy - py];
        fs |= TF_ALLINBOUNDARY;
    }
    let ti = [
        line.0, line.1, 8, 8, crate::scale::px(8), draw::font().height, x, y, x + cx, y + cy, bound[0], bound[1], bound[2], bound[3], minw, minh, 0x7fff, 0x7fff,
        fs as i32,
    ];
    unsafe { pti.write_unaligned(ti) };
    1
}

/// The pointer over, or moving, some edges (none: moving it all).
fn edge_pointer(e: u8, none: u32) -> u32 {
    use pmwin::sysptr::*;
    match e {
        0 => none,
        1 | 2 => SPTR_SIZEWE,
        4 | 8 => SPTR_SIZENS,
        5 | 10 => SPTR_SIZENESW,
        _ => SPTR_SIZENWSE,
    }
}

/// WM_TRACKFRAME (mp1 = TF_ flags), as IBM's FrameTrack: move the frame
/// (TF_MOVE) or some of its edges with the mouse until the button is up,
/// or with the arrow keys (TF_SETPOINTERPOS) until Enter or a click,
/// messages going on meanwhile; Esc puts it back. A program sends it for
/// a frame without a title bar or a border of PM's. TRUE when it was
/// moved or sized: the frame is in its new place then.
fn track_frame(h: u32, tf: u32) -> u32 {
    let s = st();
    if s.drag.is_some() || s.desk.get(h).is_none_or(|w| w.style & ws::MAXIMIZED != 0) {
        return 0;
    }
    if s.is_server() {
        start_drag(h, tf_edges(tf));
        return 1;
    }
    let keys = tf & TF_SETPOINTERPOS != 0;
    let button = if s.buttons & 1 != 0 { 1 } else { s.buttons & 2 };
    if !keys && button == 0 {
        // Released already (the thread came late to the press).
        return 0;
    }
    let ptr = s.pointer;
    let start = s.my_queue_mut().map_or(ptr, |q| q.msg_pos);
    let mut ti = [0i32; 19];
    if send(h, WM_QUERYTRACKINFO, tf, ti.as_mut_ptr() as u32) == 0 || !st().desk.exists(h) {
        return 0;
    }
    let from = Rect::new(ti[6], ti[7], ti[8], ti[9]);
    let fs = ti[18] as u32;
    let bound = Rect::new(ti[10], ti[11], ti[12], ti[13]);
    let limits = Limits {
        min: (ti[14], ti[15]),
        max: (ti[16], ti[17]),
        bound: Some(if fs & TF_ALLINBOUNDARY != 0 { bound } else { Limits::partly(bound, (from.width(), from.height()), (ti[0], ti[1])) }),
        grid: (fs & TF_GRID != 0).then_some((ti[2], ti[3])),
    };
    // Its new place is the active one (not with Ctrl, as on OS/2).
    if !keys && crate::input::WinGetKeyState(HWND_DESKTOP, 0x0a) & 0x8000 == 0 {
        win::WinSetActiveWindow(HWND_DESKTOP, h);
    }
    let was = st().desk.get(h).map(|w| Rect::new(w.x, w.y, w.x + w.cx, w.y + w.cy));
    crate::state::modal_begin(TRACKING, h);
    let done = if keys {
        track_keys(h, from, fs, &limits, (ti[4].max(1), ti[5].max(1)))
    } else {
        track_mouse(h, from, tf_edges(fs), limits, start, button)
    };
    crate::state::modal_end();
    if !done {
        if let Some(r) = was.filter(|_| st().desk.exists(h)) {
            show_tracked(h, r, true);
        }
        crate::access::outline(None);
    }
    (done && st().desk.exists(h)) as u32
}

/// The next message while a frame is tracked, those that are not the
/// tracking's dispatched by the caller; None at WM_QUIT (put back).
fn track_message() -> Option<crate::state::QMsg> {
    let mut m = crate::state::QMsg::default();
    loop {
        if crate::msg::WinGetMsg(1, &mut m, 0, 0, 0) == 0 {
            crate::msg::WinPostQueueMsg(st().my_queue(), win::WM_QUIT, m.mp1, m.mp2);
            return None;
        }
        if !crate::hooks::msg_filter(&mut m, crate::hooks::MSGF_TRACK) {
            return Some(m);
        }
    }
}

/// The PM server's input thread has the frame follow the pointer; here
/// the program's messages go on, and Esc and Enter end it.
fn track_mouse(h: u32, from: Rect, edges: u8, limits: Limits, start: Point, button: u8) -> bool {
    let s = st();
    let (now, buttons) = (s.pointer, s.buttons);
    s.drag = Some(Drag { hwnd: h, start, orig: (from.left, from.bottom, from.width(), from.height()), edges, limits, button, program: false });
    s.capture = h;
    // The tracking catches up with where the pointer is now.
    if now != start || buttons & button == 0 {
        track(now, buttons);
    }
    while st().drag.as_ref().is_some_and(|d| d.hwnd == h) {
        let Some(m) = track_message() else {
            end_drag(h);
            return false;
        };
        if m.msg != WM_CHAR {
            crate::msg::WinDispatchMsg(1, &m);
            continue;
        }
        let k = Key::from(m.mp1, m.mp2);
        if !k.up() && k.vk == VK_ESC && st().drag.is_some() {
            end_drag(h);
            return false;
        }
    }
    true
}

/// The arrow keys move the frame, or first choose the edge and then move
/// it; the pointer moves it too.
fn track_keys(h: u32, from: Rect, fs: u32, limits: &Limits, key: (i32, i32)) -> bool {
    use pmwin::track::{BOTTOM, LEFT, RIGHT, TOP};
    let moving = fs & 0xf == 0xf;
    let mut edges = tf_edges(fs);
    let mut d = (0, 0);
    let mut at: Option<(i32, i32)> = None;
    let mut cur = from;
    st().capture = h;
    let end = loop {
        if !st().desk.exists(h) {
            return false;
        }
        if st().capture != h {
            break true;
        }
        let Some(m) = track_message() else { break false };
        match m.msg {
            win::WM_MOUSEMOVE => {
                crate::pointer::set_system(edge_pointer(edges, if moving { pmwin::sysptr::SPTR_MOVE } else { pmwin::sysptr::SPTR_SIZE }));
                if let Some((x, y)) = at.replace((m.x, m.y)).filter(|_| moving || edges != 0) {
                    d = (d.0 + m.x - x, d.1 + m.y - y);
                }
            }
            WM_BUTTON1DOWN => {}
            win::WM_BUTTON1UP => break true,
            WM_CHAR => {
                let k = Key::from(m.mp1, m.mp2);
                if k.up() {
                    continue;
                }
                let (across, dir) = match k.vk {
                    VK_LEFT => (true, -1),
                    VK_RIGHT => (true, 1),
                    VK_UP => (false, 1),
                    VK_DOWN => (false, -1),
                    VK_NEWLINE | VK_ENTER => break true,
                    VK_ESC => break false,
                    _ => continue,
                };
                let (low, high) = if across { (LEFT, RIGHT) } else { (BOTTOM, TOP) };
                if !moving && edges & (low | high) == 0 {
                    edges |= if dir < 0 { low } else { high };
                    continue;
                }
                if across {
                    d.0 += dir * key.0;
                } else {
                    d.1 += dir * key.1;
                }
            }
            _ => {
                crate::msg::WinDispatchMsg(1, &m);
                continue;
            }
        }
        if !moving && edges == 0 {
            continue;
        }
        let r = track::step(from, edges, d, limits);
        if r != cur {
            cur = r;
            show_tracked(h, r, false);
        }
        // Not further than it went, so the way back begins at once (but
        // for a grid's rest).
        if limits.grid.is_none() {
            d = (
                if moving || edges & LEFT != 0 { r.left - from.left } else { r.right - from.right },
                if moving || edges & BOTTOM != 0 { r.bottom - from.bottom } else { r.top - from.top },
            );
        }
    };
    if st().capture == h {
        st().capture = 0;
    }
    if end {
        show_tracked(h, cur, true);
    }
    end
}

/// Which edges of a sizing border a point (frame coordinates) is on.
pub fn edges_at(h: u32, p: Point) -> u8 {
    let (cx, cy) = ctl::size(h);
    let (bx, by) = border_of(h);
    // (IBM's FrameSizeCtlHitTest: on the border, the corners longer.)
    if p.x >= bx && p.x < cx - bx && p.y >= by && p.y < cy - by {
        return 0;
    }
    let k = bx.max(by) + 12;
    let mut e = 0;
    if p.x < k {
        e |= 1;
    }
    if p.x >= cx - k {
        e |= 2;
    }
    if p.y < k {
        e |= 4;
    }
    if p.y >= cy - k {
        e |= 8;
    }
    e
}

/// The frame forwards these from its controls to the client.
/// Messages the frame passes to its client. IBM's frame procedure sends
/// every message it does not process itself there; rs2 does so for the
/// controls' notifications and for application messages (WM_USER and
/// up: PMREXXIO posts its "output waiting" message to the frame).
fn forwarded(msg: u32) -> bool {
    matches!(msg, WM_COMMAND | WM_CONTROL | WM_VSCROLL | WM_HSCROLL | WM_INITMENU | WM_MENUSELECT | WM_MENUEND | WM_DRAWITEM | WM_MEASUREITEM) || msg >= 0x1000
}

pub extern "C" fn frame_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    match msg {
        crate::win::WM_CREATE => {
            if !st().frames.contains_key(&h) {
                setup(h, mp1);
            }
            0
        }
        WM_PAINT => {
            paint(h);
            0
        }
        crate::win::WM_TIMER if mp1 & 0xffff == TID_FLASHWINDOW => {
            let tb = WinWindowFromID(h, FID_TITLEBAR);
            if tb != 0 {
                let lit = ctl::data::<bool>(tb).is_some_and(|b| *b);
                send(tb, TBM_SETHILITE, (!lit) as u32, 0);
            }
            0
        }
        WM_BUTTON1DOWN if is_minimized(h) => {
            // The icon moves.
            win::activate(h);
            start_drag(h, 0);
            1
        }
        WM_BUTTON1DBLCLK if is_minimized(h) => {
            restore(h);
            1
        }
        WM_SETICON => {
            if let Some(f) = st().frames.get_mut(&h) {
                f.icon = mp1;
            }
            let sys = WinWindowFromID(h, FID_SYSMENU);
            if sys != 0 {
                ctl::invalidate(sys);
            }
            if is_minimized(h) {
                ctl::invalidate(h);
            }
            1
        }
        WM_QUERYICON => icon(h),
        WM_TRACKFRAME => track_frame(h, mp1 & 0xffff),
        WM_MINMAXFRAME => 0,
        WM_CHAR if is_minimized(h) => {
            let k = Key::from(mp1, mp2);
            if !k.up() && matches!(k.vk, VK_NEWLINE | VK_ENTER) {
                restore(h);
                return 1;
            }
            WinDefWindowProc(h, msg, mp1, mp2)
        }
        WM_BUTTON1DOWN => {
            // As IBM's frame: a click activates it (a frame inside
            // another window comes to the top and gets the focus).
            win::WinSetActiveWindow(HWND_DESKTOP, h);
            if fcf(h) & FCF_SIZEBORDER != 0 {
                let e = edges_at(h, ctl::mouse_pos(mp1));
                if e != 0 {
                    send(h, WM_TRACKFRAME, tf_flags(e), 0);
                }
            }
            1
        }
        // The other buttons: button 2 and 3 activate it too; a frame
        // passes no mouse button message on (to its owner).
        win::WM_BUTTON2DOWN | win::WM_BUTTON3DOWN => {
            win::WinSetActiveWindow(HWND_DESKTOP, h);
            0
        }
        0x0072..=win::WM_BUTTON3DBLCLK => 0,
        crate::win::WM_MOUSEMOVE => {
            let e = if fcf(h) & FCF_SIZEBORDER != 0 && ctl::style(h) & (ws::MAXIMIZED | ws::MINIMIZED) == 0 { edges_at(h, ctl::mouse_pos(mp1)) } else { 0 };
            crate::pointer::set_system(edge_pointer(e, pmwin::sysptr::SPTR_ARROW));
            1
        }
        WM_ACTIVATE => {
            // As IBM's FrameDrawHilite: the title bar is told
            // (TBM_SETHILITE), a frame inside another window included.
            let t = WinWindowFromID(h, FID_TITLEBAR);
            if t != 0 {
                send(t, TBM_SETHILITE, (mp1 & 0xffff != 0) as u32, 0);
            }
            // As IBM's frame procedure, the client hears of it too (EPM's
            // edit window tells its owner it is the active one, and the
            // print dialog prints through that window).
            let c = WinWindowFromID(h, FID_CLIENT);
            if c != 0 {
                send(c, msg, mp1, mp2);
            }
            0
        }
        WM_UPDATEFRAME => {
            layout(h);
            // (mp1: the FCF_ flags of what changed.)
            if mp1 & (FCF_SIZEBORDER | FCF_DLGBORDER | FCF_BORDER) != 0 {
                sysmenu_state(h);
                ctl::invalidate(h);
            }
            0
        }
        WM_SETBORDERSIZE => set_border_size(h, mp1 as i32, mp2 as i32),
        WM_QUERYBORDERSIZE => {
            if mp1 == 0 {
                return 0;
            }
            let (cx, cy) = border_of(h);
            unsafe { (mp1 as *mut [i32; 2]).write_unaligned([cx, cy]) };
            1
        }
        WM_QUERYTRACKINFO => query_track_info(h, mp1 & 0xffff, mp2 as *mut [i32; 19]),
        // A frame given the focus passes it on to the window that had it
        // last (QWL_HWNDFOCUSSAVE), else to its client.
        crate::win::WM_SETFOCUS if mp2 & 0xffff != 0 => {
            let (save, client) = st().frames.get(&h).map_or((0, 0), |f| (f.focus_save, f.client));
            let to = if save != 0 && save != h && st().desk.is_ancestor(h, save) { save } else { client };
            if st().focus == h && to != 0 && st().desk.exists(to) {
                crate::win::set_focus(to);
            }
            0
        }
        // WM_HELP from the frame's controls, its client (by default) or
        // F1 is help on the window with the focus.
        WM_HELP => {
            help::frame_help(h);
            0
        }
        // WM_QUERYFRAMEINFO: FI_FRAME | FI_ACTIVATEOK.
        0x0050 => 5,
        WM_CALCFRAMERECT => calc_frame_rect(h, mp1 as *mut crate::gpiapi::RectL, mp2 != 0),
        WM_QUERYFRAMECTLCOUNT => format(h).0.len() as u32,
        WM_FORMATFRAME => format_frame(h, mp1 as *mut Swp, mp2 as *mut crate::gpiapi::RectL),
        help::WM_QUERYHELPINFO => st().frames.get(&h).map_or(0, |f| f.help),
        help::WM_SETHELPINFO => {
            if let Some(f) = st().frames.get_mut(&h) {
                f.help = mp1;
            }
            1
        }
        WM_SYSCOMMAND if help::syscommand(h, lo(mp1), mp1, mp2) => 0,
        WM_SYSCOMMAND => {
            match lo(mp1) {
                SC_CLOSE => {
                    let client = st().frames.get(&h).map_or(0, |f| f.client);
                    post(if client != 0 { client } else { h }, WM_CLOSE, 0, 0);
                }
                SC_MAXIMIZE => maximize(h, true),
                SC_RESTORE => restore(h),
                // "Hide window" as the minimize button's behavior.
                SC_MINIMIZE if st().min_hides => hide(h),
                SC_MINIMIZE => minimize(h),
                SC_HIDE => hide(h),
                SC_APPMENU => menu::start_bar(WinWindowFromID(h, FID_MENU)),
                SC_SYSMENU => menu::start_bar(WinWindowFromID(h, FID_SYSMENU)),
                // With the keyboard, as IBM's FrameSysCommand.
                SC_MOVE if ctl::style(h) & ws::MAXIMIZED == 0 => {
                    send(h, WM_TRACKFRAME, TF_SETPOINTERPOS | tf_flags(0), 0);
                }
                SC_SIZE if ctl::style(h) & (ws::MAXIMIZED | ws::MINIMIZED) == 0 && fcf(h) & FCF_SIZEBORDER != 0 => {
                    send(h, WM_TRACKFRAME, TF_SETPOINTERPOS, 0);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            let client = st().frames.get(&h).map_or(0, |f| f.client);
            if client != 0 {
                post(client, WM_CLOSE, 0, 0);
            } else {
                WinDefWindowProc(h, msg, mp1, mp2);
            }
            0
        }
        // IBM's FrameTranslateAccel, then the default (the parent).
        crate::accel::WM_TRANSLATEACCEL => match crate::accel::frame_translate(h, mp1) {
            0 => WinDefWindowProc(h, msg, mp1, mp2),
            r => r,
        },
        WM_CHAR => {
            let k = Key::from(mp1, mp2);
            if !k.up() && k.alt() && !k.ctrl() {
                let c = k.letter(mp1);
                if c != 0 && menu::open_mnemonic(WinWindowFromID(h, FID_MENU), c) {
                    return 1;
                }
            }
            0
        }
        m if forwarded(m) => {
            let client = st().frames.get(&h).map_or(0, |f| f.client);
            if client != 0 {
                send(client, msg, mp1, mp2)
            } else {
                // No client (a dialog): the default (WM_MENUSELECT lets
                // the command through).
                WinDefWindowProc(h, msg, mp1, mp2)
            }
        }
        // Messages a frame does not know (0x7b-0xba but WM_QUERYCONVERTPOS,
        // among them the DDE messages WinDdeInitiate sends to frames;
        // everything from 0x213 on, such as the help manager's HM_
        // messages and the secondary-window library's 0x54c-0x559 that
        // MINSTALL sends to its frames, but the frame's own 0x407/0x408/
        // 0x43e/0x43f, the mouse messages 0x410-0x428, WM_FLASHWINDOW's
        // 0x691 and the bidi ones 0xbd0-0xbd3) go to its client, as in
        // IBM's frame procedure (WinFrameWndProc).
        // The mouse wheel (rs2's): a frame scrolls its own scroll bars
        // (its client passed it on).
        crate::input::WM_RS2_WHEEL | crate::input::WM_RS2_HWHEEL => WinDefWindowProc(h, msg, mp1, mp2),
        0x7b..=0xaf | 0xb1..=0xba | 0x213..=0x406 | 0x409..=0x40f | 0x429..=0x43d | 0x440..=0x690 | 0x692..=0xbcf | 0xbd4.. => {
            let c = WinWindowFromID(h, FID_CLIENT);
            if c != 0 { send(c, msg, mp1, mp2) } else { WinDefWindowProc(h, msg, mp1, mp2) }
        }
        _ => WinDefWindowProc(h, msg, mp1, mp2),
    }
}

// ---- The title bar ----

fn titlebar_paint(h: u32) {
    let active = title_active(h);
    let title = ctl::text(h);
    let hung = st().is_hung(h);
    // PP_ACTIVECOLOR/PP_INACTIVECOLOR and their text colours (IBM's
    // TitleBarQueryPresParams; a title bar takes its frame's).
    use crate::pp::{self, *};
    let colors = if active {
        (pp::or(h, PP_ACTIVECOLOR, color::sys(color::SYSCLR_ACTIVETITLE)), pp::or(h, PP_ACTIVETEXTFGNDCOLOR, color::sys(color::SYSCLR_ACTIVETITLETEXT)))
    } else {
        (pp::or(h, PP_INACTIVECOLOR, color::sys(color::SYSCLR_INACTIVETITLE)), pp::or(h, PP_INACTIVETEXTFGNDCOLOR, color::sys(color::SYSCLR_INACTIVETITLETEXT)))
    };
    draw::paint(h, |c| draw_title_in(c, &title, colors, hung));
}

/// The title bar shows its frame as active.
pub fn title_active(h: u32) -> bool {
    // A frame inside another window (an MDI child) is lit by its owner
    // with TBM_SETHILITE only.
    let lit = ctl::data::<bool>(h).is_some_and(|b| *b);
    if win::top_level(h) != ctl::parent(h) {
        return lit;
    }
    st().active == win::top_level(h) || lit
}

/// A title bar; one of a frame whose thread does not respond is grey
/// and says so.
/// A title bar in (background, text) colours.
pub fn draw_title_in(c: &mut Canvas, title: &[u8], colors: (u32, u32), hung: bool) {
    let r = c.rect();
    let (bg, fg) = if hung { (0xa0a0a0, 0xf0f0f0) } else { colors };
    c.fill(r, bg);
    let mut t = title.to_vec();
    if hung {
        t.extend_from_slice(b" (not responding)");
    }
    c.text_in(Rect::new(r.left + 2, r.bottom, r.right - 2, r.top), &t, fg, draw::DT_CENTER | draw::DT_VCENTER);
}

pub extern "C" fn titlebar_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    match msg {
        WM_PAINT => {
            titlebar_paint(h);
            0
        }
        WM_BUTTON1DOWN => {
            let frame = ctl::parent(h);
            // As IBM's title bar: the frame does it, so a subclassed one
            // can do it its own way (W32USER's).
            if is_frame(frame) {
                send(frame, WM_TRACKFRAME, tf_flags(0), 0);
            } else if frame != HWND_DESKTOP {
                start_drag(frame, 0);
            }
            1
        }
        WM_BUTTON1DBLCLK => {
            let frame = ctl::parent(h);
            if fcf(frame) & FCF_MAXBUTTON != 0 {
                let max = ctl::style(frame) & ws::MAXIMIZED != 0;
                post(frame, WM_SYSCOMMAND, if max { SC_RESTORE } else { SC_MAXIMIZE }, 0);
            }
            1
        }
        TBM_SETHILITE => {
            ctl::set_data::<bool>(h, mp1 != 0);
            ctl::invalidate(h);
            1
        }
        TBM_QUERYHILITE => ctl::data::<bool>(h).map_or(0, |b| *b as u32),
        _ => WinDefWindowProc(h, msg, mp1, mp2),
    }
}
