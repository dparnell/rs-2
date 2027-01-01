//! Views of objects, in the process running the Workplace Shell:
//!
//! - folder windows: a frame with a container (WC_CONTAINER) showing the
//!   folder's objects in icon or details view (each record keeps its
//!   object in R_KEY), or its folders in tree view (expanding as they
//!   are opened); the desktop (WPDesktop's view) covers the screen below
//!   every other window; an Explorer window (explorer.rs) has two of
//!   them, each in a client window of its own;
//! - settings notebooks: a frame with a notebook (WC_NOTEBOOK) the
//!   object fills with wpAddSettingsPages.
//!
//! The containers' notifications become method calls: Enter
//! (wpViewObject), the context menu (wpDisplayMenu), direct editing
//! (wpSetTitle), dragging (wpFormatDragItem, wpDragOver, wpDrop; dnd.rs);
//! from the keyboard Delete deletes, F2 renames, F5 refreshes and
//! Shift+F10 shows the menu. Folders tell the views when their content
//! changes (added, removed) and objects when they change (changed).
//!
//! Icon positions are kept in the folder's .ICONPOS extended attribute
//! (rs2's records: x, y, the name: a file's name or `#` and an abstract
//! object's handle in hex; `@` records the height the positions are
//! from, so that icons keep their distance from the top). Shadows' titles
//! are drawn in the shadow colour (the container's owner drawing).

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::obj::{self, OPEN_CONTENTS, OPEN_DEFAULT, OPEN_DETAILS, OPEN_EXPLORER, OPEN_SETTINGS, OPEN_TREE};
use crate::pm::*;
use crate::{abs, explorer, som, util, wps};
use crate::util::ui;

unsafe extern "C" {
    #[link_name = "PMWIN.800"]
    fn WinQueryAnchorBlock(h: u32) -> u32;
}

pub struct Rec {
    /// The object (0: a tree placeholder).
    pub obj: usize,
    pub rec: u32,
    /// The title the record shows (with a NUL; the record points at it).
    pub title: Vec<u8>,
    /// Tree view: the parent record (0: a root).
    pub parent: u32,
    /// Details view: the object's class title and real name (with NULs).
    pub class: Vec<u8>,
    pub real: Vec<u8>,
}

/// Details view's own record fields (after rs2shell's R_KEY .. R_TIME):
/// the class title and the real name.
const R_CLASS: usize = 72;
const R_REAL: usize = 76;
const REC_EXTRA: u32 = 24;

pub struct Win {
    /// The folder (or, for a notebook, the object).
    pub obj: usize,
    /// OPEN_CONTENTS, OPEN_DETAILS, OPEN_TREE or OPEN_SETTINGS.
    pub view: u32,
    pub frame: u32,
    pub client: u32,
    /// The container or the notebook.
    pub child: u32,
    pub recs: Vec<Rec>,
    pub desktop: bool,
    pub fields: bool,
    /// The container's height (icon positions are from its bottom).
    pub height: i32,
    /// A Find Results window (obj 0): the objects found, which it shows
    /// in place of a folder's content.
    pub found: Option<Vec<usize>>,
    /// A window of found objects that belongs to an object (a printer's
    /// job view): its pop-up menu is that object's.
    pub owner: usize,
    /// A pane of an Explorer window: that window (the frame's client;
    /// 0: a window of its own).
    pub host: u32,
}

static mut WINS: Vec<Win> = Vec::new();
static mut CLASS_DONE: bool = false;
/// The pop-up menu on show and its object.
pub static mut POPUP: (u32, usize) = (0, 0);
/// Direct editing: the buffer the container copies the new title to.
static mut EDIT: Vec<u8> = Vec::new();
static mut OLD_CNR: usize = 0;

const CLASS: &[u8] = b"WPS_View\0";
pub const ID_CHILD: u32 = 100;
const CN_EXPANDTREE_: u32 = 117;
const CN_COLLAPSETREE: u32 = 116;
const CN_HELP: u32 = 118;
const CMA_ICON: u32 = 0x0800;
const CM_SETANIMATIONICON: u32 = 0x0365;
const CN_DRAGAFTER: u32 = 101;
const CN_PICKUP: u32 = 135;
const VK_F2: u32 = 0x21;
const VK_F5: u32 = 0x24;
const VK_F10: u32 = 0x29;

const KC_SHIFT: u32 = 0x0008;

/// The desktop's background unless set otherwise.
pub const DESKTOP_BG: u32 = 0x2e6e8e;

/// A folder's background unless it has its own (the colour scheme's).
pub fn default_background(desktop: bool) -> u32 {
    if desktop { crate::setup::desktop_background() } else { crate::setup::folder_background() }
}

#[allow(static_mut_refs)]
pub fn wins() -> &'static mut Vec<Win> {
    unsafe { &mut WINS }
}

pub fn hab() -> u32 {
    unsafe { WinQueryAnchorBlock(HWND_DESKTOP) }
}

fn ensure_class() {
    unsafe {
        if !CLASS_DONE {
            WinRegisterClass(hab(), CLASS.as_ptr(), client_proc, 0, 4);
            CLASS_DONE = true;
        }
    }
}

pub fn find_client(client: u32) -> Option<usize> {
    wins().iter().position(|w| w.client == client)
}

fn find_cnr(cnr: u32) -> Option<usize> {
    wins().iter().position(|w| w.child == cnr && w.view != OPEN_SETTINGS)
}

pub fn find(obj: usize, view: u32) -> Option<usize> {
    if view == OPEN_EXPLORER {
        return wins().iter().position(|w| w.host != 0 && w.obj == obj && w.view == OPEN_DETAILS);
    }
    wins().iter().position(|w| w.host == 0 && w.obj == obj && w.view == view)
}

/// The view menus and commands of a frame are for (of an Explorer
/// window: the pane the user works in).
pub fn by_frame(frame: u32) -> Option<usize> {
    let w = wins().iter().position(|w| frame != 0 && w.frame == frame)?;
    if wins()[w].host != 0 { explorer::active_of(wins()[w].host) } else { Some(w) }
}

/// The view a window is to the user.
pub fn shown_view(w: usize) -> u32 {
    if wins()[w].host != 0 { OPEN_EXPLORER } else { wins()[w].view }
}

/// The folder a window is about: an Explorer's tree is part of the
/// window that shows the folder beside it.
pub fn shown_folder(w: usize) -> usize {
    if wins()[w].host != 0 { explorer::shown(wins()[w].host) } else { wins()[w].obj }
}

/// The window an object's view has (0: none).
pub fn frame_of(obj: usize, view: u32) -> u32 {
    find(obj, view).map_or(0, |i| wins()[i].frame)
}

/// Bring a view to the front.
pub fn activate(frame: u32) {
    unsafe {
        let style = WinQueryWindowULong(frame, QWL_STYLE);
        WinSetWindowPos(frame, HWND_TOP, 0, 0, 0, 0, SWP_SHOW | SWP_ACTIVATE | SWP_ZORDER | if style & WS_MINIMIZED != 0 { SWP_RESTORE } else { 0 });
    }
}

pub fn new_frame(title: &[u8], desktop: bool, class: &[u8]) -> (u32, u32) {
    ensure_class();
    let t = z(title);
    let mut fcf = if desktop { 0 } else { FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST };
    let mut client = 0;
    let frame = unsafe {
        WinCreateStdWindow(HWND_DESKTOP, 0, &mut fcf, class.as_ptr(), if desktop { b"\0".as_ptr() } else { t.as_ptr() }, WS_CLIPCHILDREN, 0, 1, &mut client)
    };
    // F1 in the view: the help manager tells the client (HM_ERROR).
    crate::help::associate(frame);
    (frame, client)
}

pub fn place(frame: u32, n: i32, w: i32, h: i32) {
    let (sw, sh) = screen();
    let (cx, cy) = (w.min(sw - 40), h.min(sh - 40));
    let x = (40 + n * 28) % (sw - cx).max(1);
    let y = (sh - cy - 40 - n * 28).max(0);
    unsafe { WinSetWindowPos(frame, 0, x, y, cx, cy, SWP_SIZE | SWP_MOVE) };
}

fn cnr_height(w: usize) -> i32 {
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(wins()[w].child, &mut r) };
    (r.t - 2).max(100)
}

/// The pels at the bottom and top of the screen the desktop's icons
/// keep clear of (the WarpCenter's strip).
static mut DESK_RESERVE: (i32, i32) = (0, 0);

/// A bar (the WarpCenter) takes `bottom` or `top` pels of the screen:
/// the desktop's icons stay out of them (0, 0: the whole screen again).
pub fn reserve_desktop(bottom: i32, top: i32) {
    if unsafe { DESK_RESERVE } == (bottom, top) {
        return;
    }
    unsafe { DESK_RESERVE = (bottom, top) };
    if let Some(w) = wins().iter().position(|w| w.desktop) {
        size_child(w);
    }
}

/// Is `frame` the desktop's window?
pub fn is_desktop(frame: u32) -> bool {
    wins().iter().any(|w| w.desktop && w.frame == frame)
}

fn size_child(w: usize) {
    let (client, child) = (wins()[w].client, wins()[w].child);
    let (b, t) = if wins()[w].desktop { unsafe { DESK_RESERVE } } else { (0, 0) };
    let mut r = RectL::default();
    unsafe {
        WinQueryWindowRect(client, &mut r);
        let (b, t) = if r.t - b - t < 100 { (0, 0) } else { (b, t) };
        WinSetWindowPos(child, 0, 0, b, r.r, r.t - b - t, SWP_SIZE | SWP_MOVE);
    }
    // A taller or shorter window: the icons keep their distance from the
    // top (positions are from the bottom).
    let (old, new) = (wins()[w].height, cnr_height(w));
    wins()[w].height = new;
    if old != 0 && old != new && wins()[w].view == OPEN_CONTENTS {
        let dy = new - old;
        for r in wins()[w].recs.iter() {
            wr(r.rec, R_Y, (rd(r.rec, R_Y) as i32 + dy) as u32);
        }
        send(child, CM_INVALIDATERECORD, 0, mp(0, CMA_REPOSITION));
        if wins()[w].desktop {
            bring_in(w);
        }
    }
}

/// Icons a smaller desktop left outside it (under the WarpCenter) go to
/// free grid places.
fn bring_in(w: usize) {
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(wins()[w].child, &mut r) };
    let c = cell(w);
    let out = |f: (i32, i32, i32, i32)| f.1 < 0 || f.3 > r.t || f.2 > r.r + c.0 / 2;
    let all: Vec<(u32, (i32, i32, i32, i32))> = wins()[w].recs.iter().map(|x| (x.rec, footprint((rd(x.rec, R_X) as i32, rd(x.rec, R_Y) as i32), extent(w, x.rec)))).collect();
    let mut used: Vec<(i32, i32, i32, i32)> = all.iter().filter(|a| !out(a.1)).map(|a| a.1).collect();
    let moving: Vec<u32> = all.iter().filter(|a| out(a.1)).map(|a| a.0).collect();
    if moving.is_empty() {
        return;
    }
    for rec in moving {
        let e = extent(w, rec);
        let p = free_slot(w, e, c, &used);
        wr(rec, R_X, p.0 as u32);
        wr(rec, R_Y, p.1 as u32);
        used.push(footprint(p, e));
    }
    send(wins()[w].child, CM_INVALIDATERECORD, 0, mp(0, CMA_REPOSITION));
    save_positions(w);
}

/// The first grid place where an icon of extent `e` and its title meet
/// none of `used`.
fn free_slot(w: usize, e: (i32, i32), c: (i32, i32), used: &[(i32, i32, i32, i32)]) -> (i32, i32) {
    for i in 0..2000 {
        let s = slot(w, i, c);
        let f = footprint(s, e);
        if !used.iter().any(|u| f.0 < u.2 && u.0 < f.2 && f.1 < u.3 && u.1 < f.3) {
            return s;
        }
    }
    slot(w, 0, c)
}

// ---- Colours ----

/// A folder view's background (RGB): the folder's own, else the
/// desktop's teal or white.
fn background_of(w: usize) -> u32 {
    crate::fs::folder_background(wins()[w].obj).unwrap_or_else(|| crate::view::default_background(wins()[w].desktop))
}

fn dark(bg: u32) -> bool {
    let (r, g, b) = ((bg >> 16) & 0xff, (bg >> 8) & 0xff, bg & 0xff);
    r * 3 + g * 6 + b < 1280
}

fn set_colors(w: usize) {
    let cnr = wins()[w].child;
    let bg = background_of(w);
    let fg: u32 = if dark(bg) { 0xffffff } else { 0 };
    unsafe {
        WinSetPresParam(cnr, 3, 4, &bg);
        WinSetPresParam(cnr, 1, 4, &fg);
    }
    // PP_FONTNAMESIZE: the folder's font (the Font Palette).
    // Else the System object's icon text font (screen.rs).
    match crate::fs::folder_font(wins()[w].obj).or_else(crate::screen::icon_text_font) {
        Some(n) => {
            let z = crate::util::z(&n);
            unsafe { WinSetPresParam(cnr, 15, z.len() as u32, z.as_ptr() as *const u32) };
        }
        None => unsafe {
            WinRemovePresParam(cnr, 15);
        },
    }
}

/// A folder's background changed: its views show it.
pub fn background_changed(folder: usize) {
    for w in 0..wins().len() {
        if wins()[w].obj == folder && wins()[w].view != OPEN_SETTINGS {
            set_colors(w);
            unsafe { WinInvalidateRect(wins()[w].child, core::ptr::null(), 1) };
        }
    }
}

// ---- Folder windows ----

/// Open a folder's view (or bring it to the front); returns its frame.
/// The desktop's client window (0 without a desktop).
pub fn desktop_client() -> u32 {
    wins().iter().find(|w| w.desktop).map_or(0, |w| w.client)
}

pub fn open_folder(folder: usize, _cnr: u32, view: u32, _param: u32) -> u32 {
    let view = match view {
        OPEN_DETAILS | OPEN_TREE | OPEN_EXPLORER => view,
        _ => OPEN_CONTENTS,
    };
    if let Some(i) = find(folder, view) {
        let f = wins()[i].frame;
        if !wins()[i].desktop {
            activate(f);
        }
        return f;
    }
    if view == OPEN_EXPLORER {
        return explorer::open(folder);
    }
    let desktop = view == OPEN_CONTENTS && wps::is(folder, "WPDesktop") && !wins().iter().any(|w| w.desktop);
    let mut title = line_title(folder);
    if !desktop {
        title.extend_from_slice(view_suffix(view));
    }
    make_view(folder, view, &title, desktop, None, 0)
}

/// A Find Results window: the objects found, shown as a folder's are.
pub fn open_results(title: &[u8], found: Vec<usize>) -> usize {
    let mut t = title.to_vec();
    t.extend_from_slice(view_suffix(OPEN_CONTENTS));
    make_view(0, OPEN_CONTENTS, &t, false, Some(found), 0);
    wins().len() - 1
}

/// A window of objects that belongs to `owner` (a printer's job view:
/// its jobs), as icons or details (`view`: OPEN_CONTENTS or
/// OPEN_DETAILS; a printer's details are its jobs').
pub fn open_owned(title: &[u8], objs: Vec<usize>, owner: usize, view: u32) -> usize {
    let mut t = title.to_vec();
    t.extend_from_slice(view_suffix(view));
    make_view(0, view, &t, false, Some(objs), owner);
    let w = wins().len() - 1;
    let icon = obj::call(m::WPObject::wpQueryIcon, &[owner]) as u32;
    send(wins()[w].frame, 0x0047, icon, 0);
    w
}

/// A Find Results window's objects (the search is done).
pub fn set_results(w: usize, title: &[u8], found: Vec<usize>) {
    wins()[w].found = Some(found);
    let mut t = title.to_vec();
    t.extend_from_slice(view_suffix(wins()[w].view));
    let t = z(&t);
    unsafe { WinSetWindowText(wins()[w].frame, t.as_ptr()) };
    fill(w);
    arrange(w);
}

/// A view window (a frame with a container) of a folder or of found
/// objects.
fn make_view(folder: usize, view: u32, title: &[u8], desktop: bool, found: Option<Vec<usize>>, owner: usize) -> u32 {
    let (frame, client) = new_frame(title, desktop, CLASS);
    if frame == 0 {
        return 0;
    }
    // Warp 4's folder menu bar (the folder's setting, else the System
    // object's).
    if !desktop && folder != 0 && crate::usermenu::menu_bar(folder) {
        add_menu_bar(frame);
    }
    let w = add_container(folder, view, frame, client, desktop, found, owner, 0);
    let cnr = wins()[w].child;
    let (sw, sh) = screen();
    if desktop {
        unsafe {
            WinSetWindowPos(frame, HWND_BOTTOM, 0, 0, sw, sh, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ZORDER);
            Rs2SetDesktopWindow(frame);
            // Files other programs make or delete in open folders.
            WinStartTimer(WinQueryAnchorBlock(HWND_DESKTOP), client, crate::fs::TID_SYNC, crate::fs::SYNC_MS);
        }
    } else {
        if folder != 0 {
            unsafe { send(frame, 0x0047, obj::call(m::WPObject::wpQueryIcon, &[folder]) as u32, 0) };
        }
        place(frame, wins().len() as i32, sw * 11 / 20, sh / 2);
    }
    size_child(w);
    fill(w);
    update_use(folder);
    if !desktop {
        activate(frame);
    }
    unsafe { WinSetFocus(HWND_DESKTOP, cnr) };
    frame
}

/// The container of a view, in its client window.
fn add_container(folder: usize, view: u32, frame: u32, client: u32, desktop: bool, found: Option<Vec<usize>>, owner: usize, host: u32) -> usize {
    // One folder at a time in an Explorer's tree.
    let select = if host != 0 && view == OPEN_TREE { CCS_SINGLESEL } else { CCS_EXTENDSEL };
    let cnr = unsafe {
        WinCreateWindow(client, WC_CONTAINER, b"\0".as_ptr(), WS_VISIBLE | select, 0, 0, 10, 10, client, HWND_TOP, ID_CHILD, core::ptr::null(), core::ptr::null())
    };
    unsafe { OLD_CNR = WinSubclassWindow(cnr, cnr_proc) as usize };
    wins().push(Win { obj: folder, view, frame, client, child: cnr, recs: Vec::new(), desktop, fields: false, height: 0, found, owner, host });
    let w = wins().len() - 1;
    let mut ci = [0u32; 23];
    ci[0] = 92;
    // Owner drawing: shadows' titles (see draw_item); the rest as the
    // folder's View settings say.
    ci[5] = CA_OWNERDRAW | crate::viewset::attr(folder, view, desktop);
    send(cnr, CM_SETCNRINFO, ci.as_ptr() as u32, CMA_FLWINDOWATTR);
    if view == OPEN_DETAILS {
        add_fields(w);
    }
    set_colors(w);
    w
}

/// A pane of an Explorer window (`host`): its client window. It is not
/// filled yet.
pub fn add_pane(frame: u32, host: u32, id: u32, folder: usize, view: u32) -> u32 {
    ensure_class();
    let client = unsafe { WinCreateWindow(host, CLASS.as_ptr() as u32, b"\0".as_ptr(), WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, 10, 10, host, HWND_TOP, id, core::ptr::null(), core::ptr::null()) };
    add_container(folder, view, frame, client, false, None, 0, host);
    client
}

/// The details pane of an Explorer window has another folder: its
/// columns, colours and content.
pub fn show_content(w: usize) {
    send(wins()[w].child, CM_REMOVEDETAILFIELDINFO, 0, mp(0, CMA_FREE | CMA_INVALIDATE));
    add_fields(w);
    set_colors(w);
    fill(w);
}

/// An object's title on one line, for a title bar (CR LF is one break).
pub fn line_title(o: usize) -> Vec<u8> {
    let mut t = obj::title(o);
    let mut cr = false;
    t.retain(|&b| !(core::mem::replace(&mut cr, b == b'\r') && b == b'\n'));
    t.iter_mut().filter(|b| matches!(**b, b'\r' | b'\n')).for_each(|b| *b = b' ');
    t
}

fn view_suffix(view: u32) -> &'static [u8] {
    match view {
        OPEN_DETAILS => b" - Details View",
        OPEN_TREE => b" - Tree View",
        OPEN_EXPLORER => b" - Explorer View",
        OPEN_SETTINGS => b" - Properties",
        _ => b" - Icon View",
    }
}

/// Details view columns: icon and title.
fn add_fields(w: usize) {
    let cnr = wins()[w].child;
    // A printer's job view: the jobs' details, those its View page shows.
    let owner = wins()[w].owner;
    let jobs = owner != 0 && wps::is(owner, "WPPrinter");
    // The Hardware Manager: its devices' type and resources (hwmgr.rs).
    let hw = crate::hwmgr::is_manager(wins()[w].obj);
    let cols = if jobs {
        crate::printobj::JOB_COLUMNS
    } else if hw {
        crate::hwmgr::COLUMNS
    } else {
        crate::viewset::COLUMNS
    };
    let first = send(cnr, CM_ALLOCDETAILFIELDINFO, cols.len() as u32, 0);
    if first == 0 {
        return;
    }
    let hidden = if jobs {
        crate::printer::hidden_columns(owner)
    } else if hw {
        0
    } else {
        crate::viewset::hidden_columns(crate::fs::view_flags(wins()[w].obj))
    };
    // CFA_INVISIBLE, CFA_FIREADONLY on all; the data's type and offset.
    const CFA_INVISIBLE: u32 = 0x0040;
    let text = CFA_STRING | CFA_SEPARATOR | CFA_FIREADONLY;
    let hw_kinds: [(u32, usize); 7] =
        [(CFA_BITMAPORICON, R_HPTR), (CFA_STRING | CFA_SEPARATOR | CFA_FIREADONLY, R_PSZNAME), (text, R_CLASS), (text, R_REAL), (text, R_SIZE), (text, R_DATE), (text, R_TIME)];
    let kinds: [(u32, usize); 7] = if hw { hw_kinds } else { [
        (CFA_BITMAPORICON, R_HPTR),
        (CFA_STRING | CFA_SEPARATOR, R_PSZNAME),
        (CFA_STRING | CFA_SEPARATOR | CFA_FIREADONLY, R_CLASS),
        (CFA_STRING | CFA_SEPARATOR | CFA_FIREADONLY, R_REAL),
        (CFA_ULONG | CFA_RIGHT | CFA_SEPARATOR | CFA_FIREADONLY, R_SIZE),
        (CFA_DATE | CFA_SEPARATOR | CFA_FIREADONLY, R_DATE),
        (CFA_TIME | CFA_SEPARATOR | CFA_FIREADONLY, R_TIME),
    ] };
    let mut f = first;
    for (i, &(kind, off)) in kinds.iter().enumerate() {
        let inv = if hidden & (1 << i) != 0 { CFA_INVISIBLE } else { 0 };
        wr(f, 4, kind | CFA_VCENTER | inv);
        wr(f, 8, CFA_LEFT | CFA_VCENTER);
        wr(f, 12, cols[i].as_ptr() as u32);
        wr(f, 16, off as u32);
        f = rd(f, 24);
        if f == 0 {
            break;
        }
    }
    let fi: [u32; 4] = [16, CMA_END, 1, cols.len() as u32];
    send(cnr, CM_INSERTDETAILFIELDINFO, first, fi.as_ptr() as u32);
    wins()[w].fields = true;
}

const CM_REMOVEDETAILFIELDINFO: u32 = 0x0345;

/// A folder's View settings changed: its open views take them.
pub fn restyle(folder: usize) {
    for w in 0..wins().len() {
        let win = &wins()[w];
        if win.obj != folder || win.view == OPEN_SETTINGS || win.desktop {
            continue;
        }
        let cnr = win.child;
        let mut ci = [0u32; 23];
        ci[0] = 92;
        ci[5] = CA_OWNERDRAW | crate::viewset::attr(folder, win.view, false);
        send(cnr, CM_SETCNRINFO, ci.as_ptr() as u32, CMA_FLWINDOWATTR);
        if win.view == OPEN_DETAILS {
            send(cnr, CM_REMOVEDETAILFIELDINFO, 0, mp(0, CMA_FREE | CMA_INVALIDATE));
            add_fields(w);
        }
        fill(w);
    }
}

fn visible(o: usize) -> bool {
    obj::call(m::WPObject::wpQueryStyle, &[o]) as u32 & obj::OBJSTYLE_NOTVISIBLE == 0
}

/// The objects a folder view shows (not the invisible ones, only those
/// its Include page lets in), in its sort order. While it is still being
/// read: those there are.
fn visible_content(folder: usize) -> Vec<usize> {
    let mut v = Vec::new();
    if crate::reader::ensure(folder) {
        v.extend(crate::fs::content_now(folder).iter().copied().filter(|&o| visible(o) && crate::sortinc::included(folder, o)));
        crate::sortinc::order(crate::fs::sort_of(folder).0, &mut v);
        return v;
    }
    let mut o = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[folder, 0, 0]);
    while o != 0 && v.len() < 10000 {
        if visible(o) && crate::sortinc::included(folder, o) {
            v.push(o);
        }
        o = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[folder, o, 1]);
    }
    crate::sortinc::order(crate::fs::sort_of(folder).0, &mut v);
    v
}

/// A folder's sort order changed: its views sort again (icons laid out
/// in the new order).
pub fn sorted(folder: usize) {
    for w in 0..wins().len() {
        if wins()[w].obj == folder && wins()[w].view != OPEN_SETTINGS {
            fill(w);
            arrange(w);
        }
    }
}

fn title_bytes(o: usize) -> Vec<u8> {
    let mut t = obj::title(o);
    t.push(0);
    t
}

fn set_rec(r: u32, rec: &Rec, icon: u32) {
    let name = rec.title.as_ptr() as u32;
    for off in [R_PSZICON, R_PSZTEXT, R_PSZNAME, R_PSZTREE] {
        wr(r, off, name);
    }
    wr(r, R_HPTR, icon);
    wr(r, R_HPTRMINI, icon);
    wr(r, R_KEY, rec.obj as u32);
    if !rec.class.is_empty() {
        wr(r, R_CLASS, rec.class.as_ptr() as u32);
    }
    if !rec.real.is_empty() {
        wr(r, R_REAL, rec.real.as_ptr() as u32);
    }
}

/// Details view's data of an object: class title, real name, and for a
/// file its size and last write date and time (CDATE, CTIME).
fn details_of(o: usize) -> (Vec<u8>, Vec<u8>, u32, u32, u32) {
    if let Some(d) = crate::printobj::job_details(o) {
        return d;
    }
    let cls = som::class_of(o);
    let t = wps::call("M_WPObject", m::M_WPObject::wpclsQueryTitle, &[cls]) as *const u8;
    let mut class = if t.is_null() { Vec::new() } else { util::cstr(t).to_vec() };
    class.push(0);
    let Some(p) = wps::path_of(o) else { return (class, Vec::new(), 0, 0, 0) };
    let mut real = util::split_path(&p).1;
    real.push(0);
    let Some(st) = crate::reader::stat(&p) else { return (class, real, 0, 0, 0) };
    // FDATE: day 0-4, month 5-8, year-1980 9-15; FTIME: seconds/2 0-4,
    // minutes 5-10, hours 11-15.
    let (d, t) = (st.fdate_write as u32, st.ftime_write as u32);
    let date = (d & 0x1f) | ((d >> 5) & 0xf) << 8 | (1980 + (d >> 9)) << 16;
    let time = (t >> 11) | ((t >> 5) & 0x3f) << 8 | ((t & 0x1f) * 2) << 16;
    (class, real, st.cb_file, date, time)
}

/// Insert records (each under its parent, or at the top level).
pub fn insert_recs(w: usize, list: &[(usize, u32)]) -> Vec<u32> {
    let cnr = wins()[w].child;
    let mut made = Vec::new();
    for &(o, parent) in list {
        let r = send(cnr, CM_ALLOCRECORD, REC_EXTRA, 1);
        if r == 0 {
            break;
        }
        let mut rec = Rec { obj: o, rec: r, title: if o == 0 { alloc::vec![0] } else { title_bytes(o) }, parent, class: Vec::new(), real: Vec::new() };
        // A device of the Hardware Manager: its texts (kept with it).
        let hw = if o != 0 && wins()[w].view == OPEN_DETAILS { crate::hwmgr::detail_strings(o) } else { None };
        if let Some(s) = hw {
            for (off, p) in [R_CLASS, R_REAL, R_SIZE, R_DATE, R_TIME].into_iter().zip(s) {
                wr(r, off, p);
            }
        } else if o != 0 && wins()[w].view == OPEN_DETAILS {
            let (class, real, size, date, time) = details_of(o);
            rec.class = class;
            rec.real = real;
            wr(r, R_SIZE, size);
            wr(r, R_DATE, date);
            wr(r, R_TIME, time);
        }
        let icon = if o == 0 { 0 } else { crate::templates::view_icon(o) };
        set_rec(r, &rec, icon);
        if o != 0 && in_use(if wps::is(o, "WPShadow") { abs::linked(o) } else { o }) {
            wr(r, R_ATTR, rd(r, R_ATTR) | CRA_INUSE);
            show_open(cnr, r, o, true);
        }
        wins()[w].recs.push(rec);
        made.push(r);
        let ri: [u32; 6] = [24, if parent == 0 { next_after(w, r) } else { CMA_END }, parent, 0, 1, 1];
        send(cnr, CM_INSERTRECORD, r, ri.as_ptr() as u32);
    }
    if wins()[w].view == OPEN_CONTENTS {
        // (Icons get their places first: place_icons.)
        unsafe { WinInvalidateRect(cnr, core::ptr::null(), 1) };
    } else {
        // The records were inserted without it: the scroll bars follow.
        send(cnr, CM_INVALIDATERECORD, 0, mp(0, CMA_REPOSITION));
    }
    made
}

/// Insert records for objects of an icon or details view (at free
/// places, or kept ones).
fn insert(w: usize, objs: &[usize]) {
    if objs.is_empty() {
        return;
    }
    let list: Vec<(usize, u32)> = objs.iter().map(|&o| (o, 0)).collect();
    let made = insert_recs(w, &list);
    if wins()[w].view == OPEN_CONTENTS {
        place_icons(w, &made);
    }
}

// ---- Emphasis ----

/// Whether an object is in use: a view of it is open, or its program
/// runs.
fn in_use(o: usize) -> bool {
    wins().iter().any(|w| w.obj == o && !w.desktop && w.host == 0) || crate::launch::is_running(o) || obj::call(m::WPObject::wpFindUseItem, &[o, obj::USAGE_OPENVIEW as usize, 0]) != 0
}

/// A folder's record shows its open icon while a view of it is open, its
/// shadows' too (IBM's CM_SETANIMATIONICON).
fn show_open(cnr: u32, rec: u32, o: usize, on: bool) {
    let f = if wps::is(o, "WPShadow") { abs::linked(o) } else { o };
    let icon = if on && f != 0 && !crate::templates::is_template(o) { crate::fs::open_icon(f) } else { 0 };
    let list = [icon];
    let set: [u32; 4] = [16, (icon != 0) as u32, list.as_ptr() as u32, 1];
    send(cnr, CM_SETANIMATIONICON, rec, set.as_ptr() as u32);
}

/// An object's view opened or closed: its records, and its shadows', are
/// hatched while one is open (wpCnrSetEmphasis with CRA_INUSE).
pub fn update_use(o: usize) {
    let mut on = None;
    let folder = wps::is(o, "WPFolder");
    for w in 0..wins().len() {
        if wins()[w].view == OPEN_SETTINGS {
            continue;
        }
        for i in 0..wins()[w].recs.len() {
            let (x, rec) = (wins()[w].recs[i].obj, wins()[w].recs[i].rec);
            if x == 0 || x != o && !(wps::is(x, "WPShadow") && abs::linked(x) == o) {
                continue;
            }
            let on = *on.get_or_insert_with(|| in_use(o));
            if on != (rd(rec, R_ATTR) & CRA_INUSE != 0) {
                send(wins()[w].child, CM_SETRECORDEMPHASIS, rec, mp(on as u32, CRA_INUSE));
            }
            if folder {
                show_open(wins()[w].child, rec, x, on);
            }
        }
    }
}

/// What a pop-up menu on show is for: its view's client, the objects
/// (none: the view itself) and the menu.
static mut MENU_FOR: Option<(u32, Vec<usize>, u32)> = None;

/// A pop-up menu comes up in a view for `o`: it and, when it is
/// selected, the others selected have source emphasis meanwhile; the
/// background, when it is the view's own menu.
pub fn menu_up(client: u32, o: usize, whole: bool, menu: u32) {
    menu_down(0);
    let Some(w) = find_client(client).filter(|&w| wins()[w].view != OPEN_SETTINGS) else { return };
    let objs = if whole || record_of(w, o) == 0 { Vec::new() } else { selected(w, o) };
    menu_emphasis(w, &objs, true);
    unsafe { MENU_FOR = Some((client, objs, menu)) };
}

/// The menu (0: any) is gone.
fn menu_down(menu: u32) {
    #[allow(static_mut_refs)]
    let Some((client, objs, _)) = (unsafe { MENU_FOR.take_if(|f| menu == 0 || f.2 == menu) }) else { return };
    if let Some(w) = find_client(client) {
        menu_emphasis(w, &objs, false);
    }
}

fn menu_emphasis(w: usize, objs: &[usize], on: bool) {
    let cnr = wins()[w].child;
    if objs.is_empty() {
        send(cnr, CM_SETRECORDEMPHASIS, 0, mp(on as u32, CRA_SOURCE));
    }
    for &o in objs {
        let r = record_of(w, o);
        if r != 0 {
            send(cnr, CM_SETRECORDEMPHASIS, r, mp(on as u32, CRA_SOURCE));
        }
    }
}

/// Empty a view.
pub fn clear(w: usize) {
    send(wins()[w].child, CM_REMOVERECORD, 0, mp(0, CMA_FREE | CMA_INVALIDATE));
    wins()[w].recs.clear();
}

/// Fill a folder view from the folder's content.
pub fn fill(w: usize) {
    clear(w);
    if wins()[w].view == OPEN_TREE && wins()[w].host != 0 {
        explorer::fill_tree(w);
        return;
    }
    if wins()[w].view == OPEN_TREE {
        fill_tree(w);
        return;
    }
    let mut objs = match &wins()[w].found {
        Some(f) => f.clone(),
        None => visible_content(wins()[w].obj),
    };
    // Objects made while the folder populated (the Drives folder's
    // drives) are in the view already.
    objs.retain(|&o| !wins()[w].recs.iter().any(|r| r.obj == o && r.parent == 0));
    insert(w, &objs);
    // "Always maintain sort order": icons in that order.
    if crate::fs::sort_of(wins()[w].obj).1 {
        arrange(w);
    }
}

// ---- Tree views ----

/// Whether a tree record of `o` can be opened (a drive's root folder is
/// not woken to find out).
fn in_tree(o: usize) -> bool {
    if wps::is(o, "WPDisk") {
        abs::has_root(o)
    } else if wps::is(o, "WPShadow") {
        let t = abs::linked(o);
        t != 0 && in_tree(t)
    } else {
        wps::is(o, "WPFolder")
    }
}

/// What a tree record opens into: a folder, or a drive's root folder.
pub fn tree_folder(o: usize) -> usize {
    if wps::is(o, "WPFolder") {
        o
    } else if wps::is(o, "WPDisk") {
        abs::root_of(o)
    } else if wps::is(o, "WPShadow") {
        tree_folder(abs::linked(o))
    } else {
        0
    }
}

/// The folder's own record (open), its folders under it, each with a
/// placeholder until it is opened.
fn fill_tree(w: usize) {
    let folder = wins()[w].obj;
    let root = insert_recs(w, &[(folder, 0)]);
    let Some(&root) = root.first() else { return };
    add_subfolders(w, folder, root);
    send(wins()[w].child, CM_EXPANDTREE, root, 0);
}

fn add_subfolders(w: usize, folder: usize, parent: u32) {
    // The Hardware Manager: its devices under the adapters they are on,
    // all open.
    if let Some(list) = crate::hwmgr::tree(folder, &visible_content(folder)) {
        let mut made: Vec<(usize, u32)> = Vec::new();
        for (o, p) in list {
            let pr = made.iter().find(|x| x.0 == p && p != 0).map_or(parent, |x| x.1);
            if let Some(&r) = insert_recs(w, &[(o, pr)]).first() {
                made.push((o, r));
            }
        }
        for &(_, r) in &made {
            send(wins()[w].child, CM_EXPANDTREE, r, 0);
        }
        return;
    }
    // A tree whose folder says SHOWALLINTREEVIEW=YES shows every object.
    let all = crate::fs::shows_all_in_tree(wins()[w].obj);
    let kids: Vec<usize> = visible_content(folder).into_iter().filter(|&o| all || in_tree(o)).collect();
    // Those made while the folder populated (the Drives folder's drives)
    // are there already.
    let kids: Vec<usize> = kids.into_iter().filter(|&o| !wins()[w].recs.iter().any(|r| r.parent == parent && r.obj == o)).collect();
    let list: Vec<(usize, u32)> = kids.iter().map(|&o| (o, parent)).collect();
    let made = insert_recs(w, &list);
    // A placeholder under each folder: it may have objects of its own.
    let ph: Vec<(usize, u32)> = kids.iter().zip(made.iter()).filter(|(o, _)| in_tree(**o)).map(|(_, &r)| (0, r)).collect();
    insert_recs(w, &ph);
}

/// CN_EXPANDTREE: a record opened for the first time gets its folders in
/// place of its placeholder.
fn expand(w: usize, rec: u32) {
    let Some(ph) = wins()[w].recs.iter().position(|r| r.parent == rec && r.obj == 0) else { return };
    let prec = wins()[w].recs[ph].rec;
    wins()[w].recs.remove(ph);
    let arr = [prec];
    send(wins()[w].child, CM_REMOVERECORD, arr.as_ptr() as u32, mp(1, CMA_FREE | CMA_INVALIDATE));
    let o = rd(rec, R_KEY) as usize;
    let client = wins()[w].client;
    let f = tree_folder(o);
    // A share's root is waited for with the messages going on.
    let Some(w) = find_client(client).filter(|&w| wins()[w].recs.iter().any(|r| r.rec == rec)) else { return };
    if f != 0 {
        add_subfolders(w, f, rec);
    }
}

// ---- Icon positions ----

/// The name an object's position is kept under.
fn identity(o: usize) -> Vec<u8> {
    match wps::path_of(o) {
        Some(p) if wps::is(o, "WPFileSystem") => util::split_path(&p).1.to_ascii_uppercase(),
        _ => {
            let mut v = b"#".to_vec();
            v.extend_from_slice(&util::hex(obj::handle(o)));
            v
        }
    }
}

fn positions(folder: usize) -> Vec<(Vec<u8>, i32, i32)> {
    let Some(path) = wps::path_of(folder) else { return Vec::new() };
    let b = match crate::reader::iconpos(&path) {
        Some(v) => v.get(4..).unwrap_or(&[]).to_vec(),
        None => match util::ea_read(&path, b".ICONPOS") {
            Some((_, b)) => b,
            None => return Vec::new(),
        },
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i + 9 <= b.len() {
        let x = i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let y = i32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]);
        let n = b[i + 8] as usize;
        let Some(name) = b.get(i + 9..i + 9 + n) else { break };
        out.push((name.to_vec(), x, y));
        i += 9 + n;
    }
    out
}

/// Keep the icon positions of a view's folder.
pub fn save_positions(w: usize) {
    if wins()[w].view != OPEN_CONTENTS {
        return;
    }
    // Not without the places of icons that are still to come.
    if crate::reader::reading(wins()[w].obj) {
        crate::reader::placed(wins()[w].obj);
        return;
    }
    let Some(path) = wps::path_of(wins()[w].obj) else { return };
    let mut b = Vec::new();
    let mut put = |name: &[u8], x: i32, y: i32| {
        b.extend_from_slice(&x.to_le_bytes());
        b.extend_from_slice(&y.to_le_bytes());
        b.push(name.len().min(255) as u8);
        b.extend_from_slice(&name[..name.len().min(255)]);
    };
    put(b"@", 0, cnr_height(w));
    for r in wins()[w].recs.iter() {
        put(&identity(r.obj), rd(r.rec, R_X) as i32, rd(r.rec, R_Y) as i32);
    }
    util::ea_write(&path, b".ICONPOS", Some((util::EAT_BINARY, &b)));
    crate::reader::iconpos_written(&path, &b);
}

/// The grid cell of a view. Titles break only at their line ends (as
/// PMCTLS draws them), and the Workplace Shell steps from one icon to
/// the next by IconTextWidth (PMWP's ShlCalcIconPosition): the widest
/// title line plus 10, at least twice the icon. So the cell is as wide
/// as the widest title needs and as tall as the most title lines: a
/// long title never reaches into the next icon's place.
pub fn cell(w: usize) -> (i32, i32) {
    let (bw, bh) = if wins()[w].desktop { (ui(96), ui(86)) } else { (ui(88), ui(70)) };
    if !wins()[w].desktop && wins()[w].view != OPEN_CONTENTS {
        return (bw, bh);
    }
    let (mut tw, mut th) = (0, 0);
    for r in wins()[w].recs.iter() {
        let (iw, h) = extent(w, r.rec);
        tw = tw.max(iw);
        th = th.max(h);
    }
    (bw.max(tw + 8), bh.max(ui(32 + 4) + th + 8))
}

/// An icon view record's IconTextWidth (its widest title line plus 10,
/// at least twice the icon) and its title's height.
fn extent(w: usize, rec: u32) -> (i32, i32) {
    // QUERYRECORDRECT: cb, pRecord, fRightSplitWindow, fsExtent.
    let q: [u32; 4] = [16, rec, 0, CMA_TEXT];
    let mut t = RectL::default();
    if send(wins()[w].child, CM_QUERYRECORDRECT, &mut t as *mut RectL as u32, q.as_ptr() as u32) == 0 {
        return (64, 16);
    }
    // The text rectangle is 4 wider than its widest line.
    ((t.r - t.l - 4 + 10).max(64), t.t - t.b)
}

/// The place an icon at `p` (its lower left corner) takes with its title
/// below it, for its extent `e`: left, bottom, right, top.
fn footprint(p: (i32, i32), e: (i32, i32)) -> (i32, i32, i32, i32) {
    let cx = p.0 + ui(16);
    (cx - e.0 / 2, p.1 - 4 - e.1, cx + e.0 / 2, p.1 + ui(32))
}

/// The grid place `i` for cells of `cell`: rows from the top left (the
/// desktop: columns), with room for the titles centred under the icons.
fn slot(w: usize, i: i32, cell: (i32, i32)) -> (i32, i32) {
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(wins()[w].child, &mut r) };
    let (aw, ah) = (r.r.max(100), (r.t - 2).max(100));
    let (cw, ch) = cell;
    if wins()[w].desktop {
        let per_col = ((ah - 16) / ch).max(1);
        let (col, row) = (i / per_col, i % per_col);
        (ui(16) + col * cw + (cw - ui(32)) / 2 - ui(16), ah - ui(12 + 32) - row * ch)
    } else {
        let per_row = ((aw - 8) / cw).max(1);
        let (row, col) = (i / per_row, i % per_row);
        (ui(4) + col * cw + (cw - ui(32)) / 2, ah - ui(8 + 32) - row * ch)
    }
}

/// Where the next icons come to in a view: something is dropped there.
struct Landing {
    client: u32,
    /// The first icon's place, from the container's corner; then the left
    /// edge of the next one's.
    first: bool,
    x: i32,
    y: i32,
    /// How many are still to come, and since when nothing came (ms).
    left: usize,
    since: u32,
}

static mut LANDING: Option<Landing> = None;

fn ms() -> u32 {
    let mut ms = 0u32;
    unsafe { DosQuerySysInfo(14, 14, &mut ms, 4) };
    ms
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.348"]
    fn DosQuerySysInfo(from: u32, to: u32, buf: *mut u32, cb: u32) -> u32;
}

/// The next `n` objects that come to a view land at `p` (from the
/// container's corner).
pub fn land_at(w: usize, p: PointL, n: usize) {
    let l = (wins()[w].view == OPEN_CONTENTS && n > 0).then(|| Landing { client: wins()[w].client, first: true, x: p.x.max(0), y: p.y.max(0), left: n, since: ms() });
    unsafe { LANDING = l };
}

/// The next `n` objects that come to a details view go after record
/// `after` (CMA_FIRST: before the others).
pub fn land_after(w: usize, after: u32, n: usize) {
    unsafe { AFTER = (n > 0).then(|| (wins()[w].client, after, n, ms())) };
}

static mut AFTER: Option<(u32, u32, usize, u32)> = None;

/// Where record `r`, new in a view, goes: after what something was just
/// dropped after, else last.
fn next_after(w: usize, r: u32) -> u32 {
    let a = unsafe { &mut *(&raw mut AFTER) };
    let Some((client, after, n, since)) = *a else { return CMA_END };
    if client != wins()[w].client {
        return CMA_END;
    }
    *a = (n > 1).then(|| (client, r, n - 1, ms()));
    let there = after == CMA_FIRST || wins()[w].recs.iter().any(|x| x.rec == after);
    if there && ms().wrapping_sub(since) < 60_000 { after } else { CMA_END }
}

/// Records of a details view go after `after` (CMA_FIRST: before the
/// others), until it is filled again.
pub fn reorder(w: usize, recs: &[u32], mut after: u32) {
    if recs.contains(&after) {
        return;
    }
    let cnr = wins()[w].child;
    for &r in recs {
        let attr = rd(r, R_ATTR);
        let list = [r];
        send(cnr, CM_REMOVERECORD, list.as_ptr() as u32, mp(1, 0));
        let ri: [u32; 6] = [24, after, 0, 0, 1, 1];
        send(cnr, CM_INSERTRECORD, r, ri.as_ptr() as u32);
        if attr & CRA_INUSE != 0 {
            show_open(cnr, r, rd(r, R_KEY) as usize, true);
        }
        if attr & CRA_CURSORED != 0 {
            send(cnr, CM_SETRECORDEMPHASIS, r, mp(1, CRA_CURSORED));
        }
        after = r;
    }
    unsafe { WinInvalidateRect(cnr, core::ptr::null(), 1) };
}

/// Put icons where something was dropped, as the Workplace Shell does
/// (PMWP's ShlCalcIconPosition): the first there, the others in a row to
/// the right, each IconTextWidth wide, in further rows below when the
/// window is full. Returns how many there was a place for.
pub fn land(w: usize, recs: &[u32]) -> usize {
    #[allow(static_mut_refs)]
    let Some(l) = (unsafe { LANDING.as_mut() }).filter(|l| l.client == wins()[w].client && ms().wrapping_sub(l.since) < 60_000) else { return 0 };
    let cnr = wins()[w].child;
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(cnr, &mut r) };
    let (width, icon) = (r.r, ui(32));
    let n = recs.len().min(l.left);
    for &rec in &recs[..n] {
        // What moves comes to the top.
        send(cnr, CM_ERASERECORD, rec, 0);
        // The workspace from the icon (CMA_ICON) as it is now.
        let q: [u32; 4] = [16, rec, 0, CMA_ICON];
        let mut at = RectL::default();
        send(cnr, CM_QUERYRECORDRECT, &mut at as *mut RectL as u32, q.as_ptr() as u32);
        let (ox, oy) = (rd(rec, R_X) as i32 - at.l, rd(rec, R_Y) as i32 - at.b);
        let iw = extent(w, rec).0;
        let x = if l.first {
            l.first = false;
            l.x
        } else {
            if l.x + iw > width {
                l.x = icon / 8;
                l.y -= 2 * icon;
            }
            l.x + (iw - icon) / 2
        };
        wr(rec, R_X, (x + ox) as u32);
        wr(rec, R_Y, (l.y + oy) as u32);
        l.x = x + iw - (iw - 10 - icon) / 2;
    }
    l.left -= n;
    l.since = ms();
    if l.left == 0 {
        unsafe { LANDING = None };
    }
    n
}

/// Place records: where something was just dropped, where the folder
/// keeps them, else on free grid places.
fn place_icons(w: usize, recs: &[u32]) {
    let landed = land(w, recs);
    let recs = &recs[landed..];
    let kept = positions(wins()[w].obj);
    let dy = kept.iter().find(|p| p.0 == b"@").map_or(0, |p| cnr_height(w) - p.2);
    let (cw, ch) = cell(w);
    let icon_view = wins()[w].desktop || wins()[w].view == OPEN_CONTENTS;
    let ext = |r: u32| if icon_view { extent(w, r) } else { (cw - 8, ch - 44) };
    // The places taken: icons and their titles.
    let mut used: Vec<(i32, i32, i32, i32)> = wins()[w].recs.iter().filter(|r| !recs.contains(&r.rec)).map(|r| footprint((rd(r.rec, R_X) as i32, rd(r.rec, R_Y) as i32), ext(r.rec))).collect();
    let mut unplaced = Vec::new();
    for &r in recs {
        let o = rd(r, R_KEY) as usize;
        let id = identity(o);
        match kept.iter().find(|p| p.0 == id) {
            Some(&(_, x, y)) => {
                wr(r, R_X, x as u32);
                wr(r, R_Y, (y + dy) as u32);
                used.push(footprint((x, y + dy), ext(r)));
            }
            None => unplaced.push(r),
        }
    }
    let placed_new = !unplaced.is_empty() || landed > 0;
    for r in unplaced {
        // The first grid place where the icon and its title meet nothing
        // (an icon kept from a narrower grid can be next to it).
        let e = ext(r);
        let p = free_slot(w, e, (cw, ch), &used);
        wr(r, R_X, p.0 as u32);
        wr(r, R_Y, p.1 as u32);
        used.push(footprint(p, e));
    }
    send(wins()[w].child, CM_INVALIDATERECORD, 0, mp(0, CMA_REPOSITION));
    // Icons given a place now keep it (the folder's .ICONPOS), as the
    // Workplace Shell remembers where it put an object: the desktop of a
    // new install, or one an installer added folders to (Open Watcom's),
    // came up in another order at the next start.
    if placed_new && wins()[w].view == OPEN_CONTENTS {
        save_positions(w);
    }
}

/// Arrange: every icon on the grid (kept).
pub fn arrange(w: usize) {
    if wins()[w].view != OPEN_CONTENTS {
        return;
    }
    let c = cell(w);
    for i in 0..wins()[w].recs.len() {
        let p = slot(w, i as i32, c);
        let r = wins()[w].recs[i].rec;
        wr(r, R_X, p.0 as u32);
        wr(r, R_Y, p.1 as u32);
    }
    send(wins()[w].child, CM_INVALIDATERECORD, 0, mp(0, CMA_REPOSITION));
    save_positions(w);
}

// ---- Following changes ----

/// An object came into a folder: the folder's views show it.
pub fn added(folder: usize, o: usize) {
    if !visible(o) {
        return;
    }
    for w in 0..wins().len() {
        if wins()[w].view == OPEN_SETTINGS || wins()[w].recs.iter().any(|r| r.obj == o && r.parent == 0) {
            continue;
        }
        if wins()[w].obj == folder && wins()[w].view != OPEN_TREE {
            if !crate::sortinc::included(folder, o) {
                continue;
            }
            if crate::fs::sort_of(folder).1 {
                fill(w);
                continue;
            }
            insert(w, &[o]);
        } else if wins()[w].view == OPEN_TREE && in_tree(o) {
            // Under the folder's record, if it is open.
            add_to_tree(w, folder, o);
        }
    }
}

/// A folder's (or, in a tree that shows all, any) object goes under its
/// folder's records that are open.
fn add_to_tree(w: usize, folder: usize, o: usize) {
    let parents: Vec<u32> = wins()[w].recs.iter().filter(|r| r.obj == folder || r.obj != 0 && stands_for(r.obj, folder)).map(|r| r.rec).collect();
    for p in parents {
        if !wins()[w].recs.iter().any(|r| r.parent == p && (r.obj == 0 || r.obj == o)) {
            let made = insert_recs(w, &[(o, p)]);
            if in_tree(o) {
                let ph: Vec<(usize, u32)> = made.iter().map(|&r| (0, r)).collect();
                insert_recs(w, &ph);
            }
        }
    }
}

/// Whether a tree record of `o` opens into `folder`, which is awake: a
/// drive or a shadow (nothing is woken to find out).
pub fn stands_for(o: usize, folder: usize) -> bool {
    if wps::is(o, "WPDisk") {
        wps::is(folder, "WPRootFolder") && wps::path_of(folder).is_some_and(|p| p.first() == abs::drive_letter(o).as_ref())
    } else {
        wps::is(o, "WPShadow") && abs::linked(o) == folder
    }
}

/// Whether a view shows a folder's content (a tree view: its record is
/// there).
pub fn shows(folder: usize) -> bool {
    wins().iter().any(|w| w.view != OPEN_SETTINGS && (w.obj == folder || w.view == OPEN_TREE && w.recs.iter().any(|r| r.obj == folder || r.obj != 0 && stands_for(r.obj, folder))))
}

/// Objects read from a folder come to its views (reader.rs).
pub fn added_many(folder: usize, objs: &[usize]) {
    let mut objs: Vec<usize> = objs.iter().copied().filter(|&o| visible(o) && crate::sortinc::included(folder, o)).collect();
    if objs.is_empty() {
        return;
    }
    crate::sortinc::order(crate::fs::sort_of(folder).0, &mut objs);
    for w in 0..wins().len() {
        if wins()[w].view == OPEN_SETTINGS {
            continue;
        }
        if wins()[w].view == OPEN_TREE {
            let all = crate::fs::shows_all_in_tree(wins()[w].obj);
            for &o in objs.iter().filter(|&&o| all || in_tree(o)) {
                add_to_tree(w, folder, o);
            }
        } else if wins()[w].obj == folder {
            let new: Vec<usize> = objs.iter().copied().filter(|&o| !wins()[w].recs.iter().any(|r| r.obj == o)).collect();
            insert(w, &new);
        }
    }
}

/// All of a folder has been read, after its views were shown. They are
/// filled again if they are kept sorted, or `refill`; `placed`: icons
/// got new places, which are kept now.
pub fn read_done(folder: usize, refill: bool, placed: bool) {
    let (by, always) = crate::fs::sort_of(folder);
    for w in 0..wins().len() {
        if wins()[w].obj != folder || matches!(wins()[w].view, OPEN_SETTINGS | OPEN_TREE) {
            continue;
        }
        if refill || always || by != 0 && wins()[w].view == OPEN_DETAILS {
            fill(w);
        } else if placed {
            save_positions(w);
        }
    }
}

/// A folder's windows say that it is being read.
pub fn show_reading(folder: usize, on: bool) {
    for w in wins().iter().filter(|w| w.obj == folder && w.view != OPEN_SETTINGS && !w.desktop) {
        if w.host != 0 {
            if w.view == OPEN_DETAILS {
                explorer::set_title(w.host, on);
            }
            continue;
        }
        let mut t = line_title(folder);
        t.extend_from_slice(view_suffix(w.view));
        if on {
            t.extend_from_slice(b" (reading)");
        }
        let t = z(&t);
        unsafe { WinSetWindowText(w.frame, t.as_ptr()) };
    }
}

/// An object left a folder (or went).
pub fn removed(folder: usize, o: usize) {
    if folder == 0 {
        crate::launch::forget(o);
    }
    for w in 0..wins().len() {
        if wins()[w].view == OPEN_SETTINGS {
            continue;
        }
        let tree = wins()[w].view == OPEN_TREE;
        if let Some(f) = wins()[w].found.as_mut() {
            // Find Results: the object goes when it goes.
            if folder != 0 && wps::path_of(o).is_some() && obj::folder_of(o) == folder {
                continue;
            }
            f.retain(|&x| x != o);
        } else if !(folder == 0 || wins()[w].obj == folder || tree) {
            continue;
        }
        // The object's records (in a tree, with what is under them).
        let mut gone: Vec<u32> = wins()[w].recs.iter().filter(|r| r.obj == o && (folder == 0 || !tree || parent_obj(w, r.parent) == folder)).map(|r| r.rec).collect();
        let mut i = 0;
        while i < gone.len() {
            let p = gone[i];
            gone.extend(wins()[w].recs.iter().filter(|r| r.parent == p).map(|r| r.rec));
            i += 1;
        }
        if gone.is_empty() {
            continue;
        }
        // The top ones are removed (the container removes their children).
        let tops: Vec<u32> = gone.iter().copied().filter(|&r| wins()[w].recs.iter().find(|x| x.rec == r).is_none_or(|x| !gone.contains(&x.parent))).collect();
        send(wins()[w].child, CM_REMOVERECORD, tops.as_ptr() as u32, mp(tops.len() as u32, CMA_FREE | CMA_INVALIDATE));
        wins()[w].recs.retain(|r| !gone.contains(&r.rec));
    }
    // Its own views close; an Explorer window goes to another folder.
    explorer::removed(folder, o);
    let own: Vec<u32> = wins().iter().filter(|w| w.obj == o && !w.desktop && w.host == 0).map(|w| w.frame).collect();
    for f in own {
        close_frame(f);
    }
}

fn parent_obj(w: usize, parent: u32) -> usize {
    if parent == 0 {
        return wins()[w].obj;
    }
    wins()[w].recs.iter().find(|r| r.rec == parent).map_or(0, |r| tree_folder(r.obj))
}

/// An object's title or icon changed: the records showing it.
pub fn changed(o: usize) {
    for w in 0..wins().len() {
        let cnr = wins()[w].child;
        for i in 0..wins()[w].recs.len() {
            let x = wins()[w].recs[i].obj;
            // Its shadows show its title and icon.
            if x == 0 || x != o && !(wps::is(x, "WPShadow") && abs::linked(x) == o) {
                continue;
            }
            let icon = crate::templates::view_icon(x);
            wins()[w].recs[i].title = title_bytes(x);
            let rec = &wins()[w].recs[i];
            set_rec(rec.rec, rec, icon);
            if rd(rec.rec, R_ATTR) & CRA_INUSE != 0 {
                show_open(cnr, rec.rec, x, true);
            }
            let list = [rec.rec];
            send(cnr, CM_INVALIDATERECORD, list.as_ptr() as u32, mp(1, CMA_TEXTCHANGED));
        }
        if wins()[w].obj == o && !wins()[w].desktop && wins()[w].host == 0 {
            let mut t = line_title(o);
            t.extend_from_slice(view_suffix(wins()[w].view));
            let t = z(&t);
            unsafe { WinSetWindowText(wins()[w].frame, t.as_ptr()) };
        }
    }
    if wps::is(o, "WPFolder") {
        explorer::retitle();
    }
}

/// Refresh a folder's views (its content read again).
pub fn refresh(folder: usize) {
    if crate::reader::refresh(folder).is_none() {
        wps::call("WPFolder", m::WPFolder::wpPopulate, &[folder, 0, 0, 0]);
    }
    for w in 0..wins().len() {
        if wins()[w].obj == folder && wins()[w].view != OPEN_SETTINGS {
            fill(w);
        } else if wins()[w].host != 0 && wins()[w].view == OPEN_TREE && !crate::reader::reading(folder) {
            // Folders other programs made in it.
            for &o in crate::fs::content_now(folder).to_vec().iter().filter(|&&o| visible(o) && in_tree(o)) {
                add_to_tree(w, folder, o);
            }
        }
    }
}

/// Close the windows of folders `gone` says are going (their drive is);
/// an Explorer window shows the drives instead.
pub fn close_lost(gone: &dyn Fn(usize) -> bool) {
    let lost: Vec<(u32, u32)> = wins().iter().filter(|w| !w.desktop && w.obj != 0 && gone(w.obj)).map(|w| (w.frame, w.host)).collect();
    for (frame, host) in lost {
        if host != 0 { explorer::leave(host, 0) } else { close_frame(frame) }
    }
}

pub fn close_frame(frame: u32) {
    let mut objs = Vec::new();
    // (An Explorer window has two views.)
    while let Some(i) = wins().iter().position(|w| w.frame == frame) {
        let w = wins().remove(i);
        crate::arrange::forget(w.client);
        crate::lazy::view_closing(w.client);
        if w.view != OPEN_SETTINGS {
            send(w.child, CM_REMOVERECORD, 0, mp(0, CMA_FREE));
        }
        objs.push(w.obj);
    }
    if objs.is_empty() {
        return;
    }
    explorer::forget(frame);
    unsafe { WinDestroyWindow(frame) };
    for o in objs {
        update_use(o);
    }
}

/// The object a container record stands for.
pub fn obj_of_rec(w: usize, rec: u32) -> usize {
    if rec == 0 {
        return 0;
    }
    wins()[w].recs.iter().find(|r| r.rec == rec).map_or(0, |r| r.obj)
}

/// The selected objects (with `on`, the one under the mouse, if it is
/// not selected: it alone).
pub fn selected(w: usize, on: usize) -> Vec<usize> {
    let sel: Vec<usize> = wins()[w].recs.iter().filter(|r| r.obj != 0 && rd(r.rec, R_ATTR) & CRA_SELECTED != 0).map(|r| r.obj).collect();
    if on != 0 && !sel.contains(&on) { alloc::vec![on] } else { sel }
}

pub fn record_of(w: usize, o: usize) -> u32 {
    wins()[w].recs.iter().find(|r| r.obj == o).map_or(0, |r| r.rec)
}

// ---- Settings notebooks ----

/// Open an object's settings notebook (or bring it to the front).
pub fn open_settings(o: usize) -> u32 {
    if let Some(i) = find(o, OPEN_SETTINGS) {
        activate(wins()[i].frame);
        return wins()[i].frame;
    }
    let mut title = line_title(o);
    title.extend_from_slice(b" - Properties");
    let (frame, client) = new_frame(&title, false, CLASS);
    if frame == 0 {
        return 0;
    }
    // BKS_BACKPAGESBR | BKS_MAJORTABRIGHT
    let nb = unsafe {
        WinCreateWindow(client, WC_NOTEBOOK, b"\0".as_ptr(), WS_VISIBLE | 0x0001 | 0x0010, 0, 0, 10, 10, client, HWND_TOP, ID_CHILD, core::ptr::null(), core::ptr::null())
    };
    wins().push(Win { obj: o, view: OPEN_SETTINGS, frame, client, child: nb, recs: Vec::new(), desktop: false, fields: false, height: 0, found: None, owner: 0, host: 0 });
    let w = wins().len() - 1;
    let (sw, sh) = screen();
    unsafe { send(frame, 0x0047, obj::call(m::WPObject::wpQueryIcon, &[o]) as u32, 0) };
    place(frame, wins().len() as i32, (sw * 3 / 5).max(480), (sh * 3 / 5).max(360));
    size_child(w);
    obj::call(m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    // The first page shows: BKM_QUERYPAGEID (BKA_FIRST), BKM_TURNTOPAGE.
    let first = send(nb, 0x0359, 0, mp(0x0004, 0));
    if first != 0 {
        send(nb, 0x0357, first, 0);
    }
    update_use(o);
    activate(frame);
    frame
}

// ---- Shadows' titles ----

/// WM_DRAWITEM from a container, as the Workplace Shell shows them:
/// shadows' titles (in a details view their class too) are grey on a
/// light background, and an object that is no file has no size, date or
/// time. Other records keep the container's drawing.
fn draw_item(w: usize, oi: u32) -> u32 {
    // OWNERITEM: hwnd, hps, fsState, fsAttribute, .., rclItem, idItem,
    // hItem (CNRDRAWITEMINFO: pRecord, pFieldInfo).
    let (hps, attr) = (rd(oi, 4), rd(oi, 12));
    let rect = RectL { l: rd(oi, 24) as i32, b: rd(oi, 28) as i32, r: rd(oi, 32) as i32, t: rd(oi, 36) as i32 };
    let info = rd(oi, 44);
    if info != 0 && rd(oi, 40) == 0 && rd(info, 4) != 0 {
        return draw_cell(w, hps, attr, rect, rd(info, 0), rd(info, 4));
    }
    const CRA_PICKED: u32 = 0x0200;
    if info == 0 || rd(oi, 40) != CMA_TEXT || attr & (CRA_SELECTED | CRA_PICKED) != 0 {
        return 0;
    }
    let rec = rd(info, 0);
    let Some(r) = wins()[w].recs.iter().find(|r| r.rec == rec) else { return 0 };
    if r.obj == 0 || !wps::is(r.obj, "WPShadow") {
        return 0;
    }
    let broken = abs::linked(r.obj) == 0;
    let bg = background_of(w);
    let fg: u32 = match (broken, dark(bg)) {
        (true, true) => 0xa0a0a0,
        (false, true) => return 0,
        (_, false) => SHADOW_TEXT,
    };
    let name = r.title[..r.title.len().saturating_sub(1)].to_vec();
    let icon_view = wins()[w].view == OPEN_CONTENTS;
    unsafe {
        // LCOLF_RGB
        GpiCreateLogColorTable(hps, 0, 3, 0, 0, core::ptr::null());
        WinFillRect(hps, &rect, bg as i32);
        if !icon_view {
            // One line, centred vertically.
            let mut lr = RectL { l: rect.l + 2, ..rect };
            WinDrawText(hps, name.len() as i32, name.as_ptr(), &mut lr, fg as i32, bg as i32, 0x0400);
            return 1;
        }
        // Lines as the container breaks them (at line ends only),
        // centred, from the top.
        const LINE: i32 = 16;
        let mut top = rect.t;
        for part in name.split(|&c| c == b'\n') {
            let part = part.strip_suffix(b"\r").unwrap_or(part);
            if top <= rect.b {
                break;
            }
            let mut lr = RectL { l: rect.l, r: rect.r, t: top, b: top - LINE };
            // DT_CENTER
            WinDrawText(hps, part.len() as i32, part.as_ptr(), &mut lr, fg as i32, bg as i32, 0x0100);
            top -= LINE;
        }
    }
    1
}

const SHADOW_TEXT: u32 = 0x808080;

/// A cell of a details view (1: nothing left for the container to draw).
fn draw_cell(w: usize, hps: u32, attr: u32, cell: RectL, rec: u32, field: u32) -> u32 {
    let off = rd(field, 16) as usize;
    let Some(r) = wins()[w].recs.iter().find(|r| r.rec == rec && r.obj != 0) else { return 0 };
    if matches!(off, R_SIZE | R_DATE | R_TIME) {
        return (rd(rec, off) == 0 && !wps::is(r.obj, "WPFileSystem")) as u32;
    }
    let text = match off {
        R_PSZNAME => &r.title,
        R_CLASS => &r.class,
        _ => return 0,
    };
    let bg = background_of(w);
    if attr & CRA_SELECTED != 0 || !wps::is(r.obj, "WPShadow") || dark(bg) {
        return 0;
    }
    // Where the container puts it: 12 pels in (pmwin's column_margin).
    let mut at = RectL { l: cell.l + ui(12), r: cell.r - ui(12), ..cell };
    unsafe {
        // LCOLF_RGB; DT_VCENTER.
        GpiCreateLogColorTable(hps, 0, 3, 0, 0, core::ptr::null());
        WinDrawText(hps, text.len().saturating_sub(1) as i32, text.as_ptr(), &mut at, SHADOW_TEXT as i32, bg as i32, 0x0400);
    }
    1
}

// ---- The keyboard ----

/// The containers: Delete, F2, F5 and Shift+F10 from the keyboard.
extern "C" fn cnr_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    if msg == WM_CHAR {
        if let Some(w) = find_cnr(h) {
            if select_keys(w, a, b) || crate::clip::keys(w, a, b) {
                return 1;
            }
        }
    }
    if msg == WM_CHAR && a & KC_VIRTUALKEY != 0 && a & KC_KEYUP == 0 {
        if let Some(w) = find_cnr(h) {
            let vk = b >> 16;
            if wins()[w].host != 0 && a & KC_ALT == 0 && explorer::key(w, vk) {
                return 1;
            }
            let cur = send(h, CM_QUERYRECORDEMPHASIS, CMA_FIRST, CRA_CURSORED);
            let o = if cur != 0 && cur != 0xffff_ffff { obj_of_rec(w, cur) } else { 0 };
            let frame = wins()[w].frame;
            match vk {
                VK_DELETE if o != 0 => {
                    let objs: alloc::vec::Vec<usize> = selected(w, o).into_iter().filter(|&x| obj::call(m::WPObject::wpIsDeleteable, &[x]) != 0).collect();
                    crate::delete::delete_objects(frame, &objs);
                    return 1;
                }
                VK_F2 if o != 0 => {
                    rename(w, o);
                    return 1;
                }
                VK_F5 => {
                    let f = shown_folder(w);
                    if f != 0 {
                        refresh(f);
                    } else {
                        fill(w);
                    }
                    return 1;
                }
                VK_F10 if a & KC_SHIFT != 0 && (o != 0 || wins()[w].obj != 0) => {
                    if wins()[w].host != 0 {
                        explorer::set_active(wins()[w].host, wins()[w].client);
                    }
                    let (target, kind) = if o != 0 { (o, crate::menu::MENU_OBJECTPOPUP) } else { (shown_folder(w), crate::menu::MENU_OPENVIEWPOPUP) };
                    let mut p = [PointL { x: 40, y: 40 }];
                    if cur != 0 && cur != 0xffff_ffff {
                        // QUERYRECORDRECT: cb, pRecord, fRightSplitWindow, fsExtent.
                        let q: [u32; 4] = [16, cur, 0, 1];
                        let mut r = RectL::default();
                        if send(h, CM_QUERYRECORDRECT, &mut r as *mut RectL as u32, q.as_ptr() as u32) != 0 {
                            p[0] = PointL { x: (r.l + r.r) / 2, y: (r.b + r.t) / 2 };
                        }
                    }
                    unsafe { WinMapWindowPoints(h, HWND_DESKTOP, p.as_mut_ptr(), 1) };
                    let client = wins()[w].client;
                    obj::call(m::WPObject::wpDisplayMenu, &[target, frame as usize, client as usize, p.as_ptr() as usize, kind as usize, 0]);
                    return 1;
                }
                _ => {}
            }
        }
    }
    if msg == WM_SETFOCUS && b & 0xffff != 0 {
        if let Some(w) = find_cnr(h).filter(|&w| wins()[w].host != 0) {
            explorer::set_active(wins()[w].host, wins()[w].client);
        }
    }
    let old: WndProc = unsafe { core::mem::transmute(OLD_CNR) };
    old(h, msg, a, b)
}

// ---- Folder menu bars ----

/// The pull-down of a folder window's menu bar that dropped last: its
/// client, the pull-down's id and the objects selected then.
static mut BAR: (u32, u32, Vec<usize>) = (0, 0, Vec::new());
pub const WM_INITMENU: u32 = 0x0033;
pub const WM_MENUEND: u32 = 0x0035;
const WS_MAXIMIZED: u32 = 0x0080_0000;

pub fn add_menu_bar(frame: u32) {
    let tpl = crate::menu::menu_bar_template();
    unsafe { WinCreateMenu(frame, tpl.as_ptr()) };
    send(frame, WM_UPDATEFRAME, FCF_MENU, 0);
}

/// A folder window gets or loses its menu bar; as IBM's
/// wpSetMenuBarVisibility, the frame grows or shrinks by the bar's
/// height so that the folder's area keeps its size and place.
fn set_menu_bar(w: usize, on: bool) {
    let frame = wins()[w].frame;
    let bar = unsafe { WinWindowFromID(frame, FID_MENU) };
    if (bar != 0) == on {
        return;
    }
    let cy = unsafe { WinQuerySysValue(HWND_DESKTOP, 35) }; // SV_CYMENU
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(frame, &mut swp) };
    let maxed = unsafe { WinQueryWindowULong(frame, QWL_STYLE) } & (WS_MAXIMIZED | WS_MINIMIZED) != 0;
    if on {
        add_menu_bar(frame);
        if !maxed {
            unsafe { WinSetWindowPos(frame, 0, swp.x, swp.y - cy, swp.cx, swp.cy + cy, SWP_MOVE | SWP_SIZE) };
        }
    } else {
        unsafe { WinDestroyWindow(bar) };
        send(frame, WM_UPDATEFRAME, FCF_MENU, 0);
        if !maxed {
            unsafe { WinSetWindowPos(frame, 0, swp.x, swp.y + cy, swp.cx, swp.cy - cy, SWP_MOVE | SWP_SIZE) };
        }
    }
}

/// The folders' menu bar settings changed (a folder's Menu page, or the
/// System object's): their windows follow.
pub fn update_menu_bars() {
    for w in 0..wins().len() {
        let win = &wins()[w];
        if win.desktop || win.obj == 0 || !matches!(win.view, OPEN_CONTENTS | OPEN_DETAILS | OPEN_TREE) {
            continue;
        }
        // An Explorer window goes from folder to folder: the system's.
        let on = if win.host != 0 { crate::usermenu::system_menu_bar() } else { crate::usermenu::menu_bar(win.obj) };
        set_menu_bar(w, on);
    }
}


/// The objects selected in a folder window.
fn selection(w: usize) -> Vec<usize> {
    selected(w, 0)
}

/// A pull-down of the menu bar drops: its items for the folder and the
/// selected objects.
fn init_pulldown(w: usize, id: u32, menu: u32) {
    if wins()[w].host != 0 {
        explorer::set_active(wins()[w].host, wins()[w].client);
    }
    let sel = selection(w);
    crate::arrange::set_menu_client(wins()[w].client);
    let items = crate::menu::pulldown_items(id, wins()[w].obj, &sel, shown_view(w));
    crate::menu::fill_menu(menu, &items);
    let o = sel.first().copied().unwrap_or(0);
    if id == crate::menu::WPMENUID_SELECTEDPULLDOWN && o != 0 {
        // The class's own items and the user's, as on its pop-up menu.
        crate::menu::add_class_items(o, menu);
    }
    unsafe {
        BAR = (wins()[w].client, id, sel);
        // A pop-up menu shown before and left without a choice is not
        // the one this command comes from.
        POPUP.1 = 0;
    }
}

/// Change a folder window to another view (the View pull-down): the new
/// view takes the old window's place.
fn change_view(w: usize, view: u32) {
    if shown_view(w) == view {
        return;
    }
    // The desktop stays; the view gets a window of its own.
    if wins()[w].desktop {
        obj::call(m::WPObject::wpViewObject, &[wins()[w].obj, 0, view as usize, 0]);
        return;
    }
    let (folder, old) = (shown_folder(w), wins()[w].frame);
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(old, &mut swp) };
    let f = open_folder(folder, 0, view, 0);
    if is_desktop(f) {
        close_frame(old);
    } else if f != 0 && f != old {
        unsafe { WinSetWindowPos(f, HWND_TOP, swp.x, swp.y, swp.cx, swp.cy, SWP_MOVE | SWP_SIZE | SWP_ZORDER | SWP_ACTIVATE | SWP_SHOW) };
        close_frame(old);
    }
}

pub fn select_all(w: usize, on: bool) {
    let cnr = wins()[w].child;
    for r in wins()[w].recs.iter() {
        send(cnr, CM_SETRECORDEMPHASIS, r.rec, mp(on as u32, CRA_SELECTED as u32));
    }
}

/// Commands of a folder's view, from its menu bar or its pop-up menu.
fn view_command(w: usize, id: u32) -> bool {
    use crate::menu::*;
    // An Explorer window's commands are for the folder it shows.
    let w = if wins()[w].host != 0 { explorer::list_of(wins()[w].host).unwrap_or(w) } else { w };
    match id {
        WPMENUID_SELALL => select_all(w, true),
        WPMENUID_DESELALL => select_all(w, false),
        WPMENUID_CHANGETOICON => change_view(w, OPEN_CONTENTS),
        WPMENUID_CHANGETOTREE => change_view(w, OPEN_TREE),
        WPMENUID_CHANGETODETAILS => change_view(w, OPEN_DETAILS),
        MENUID_CHANGETOEXPLORER => change_view(w, OPEN_EXPLORER),
        WPMENUID_OPENPARENT if wins()[w].host != 0 => explorer::up(wins()[w].host),
        WPMENUID_OPENPARENT => {
            let p = obj::folder_of(wins()[w].obj);
            if p != 0 {
                obj::call(m::WPObject::wpViewObject, &[p, 0, OPEN_DEFAULT as usize, 0]);
            }
        }
        _ => return false,
    }
    true
}

/// A shadow's Original, Locate: the object's folder opens with the object
/// selected.
pub fn locate(o: usize) {
    let f = obj::folder_of(o);
    if f == 0 {
        return;
    }
    obj::call(m::WPObject::wpViewObject, &[f, 0, OPEN_DEFAULT as usize, 0]);
    let Some(w) = wins().iter().position(|w| w.obj == f && w.view != OPEN_SETTINGS && (w.host == 0 || w.view == OPEN_DETAILS)) else { return };
    let r = record_of(w, o);
    if r != 0 {
        let cnr = wins()[w].child;
        select_all(w, false);
        send(cnr, CM_SETRECORDEMPHASIS, r, mp(1, CRA_SELECTED as u32 | CRA_CURSORED as u32));
    }
}

/// A command from the menu bar.
fn bar_command(w: usize, id: u32) {
    use crate::menu::*;
    let (folder, frame) = (wins()[w].obj, wins()[w].frame);
    let (pulldown, sel) = unsafe {
        let bar = &mut *(&raw mut BAR);
        bar.0 = 0;
        (bar.1, core::mem::take(&mut bar.2))
    };
    match id {
        _ if view_command(w, id) => {}
        _ => {
            let on_selection = matches!(pulldown, WPMENUID_EDITPULLDOWN | WPMENUID_SELECTEDPULLDOWN) && id != WPMENUID_FIND && id != WPMENUID_PASTE;
            if !on_selection {
                obj::call(m::WPObject::wpMenuItemSelected, &[folder, frame as usize, id as usize]);
                return;
            }
            let Some(&first) = sel.first() else { return };
            // Copy, move, shadows and delete take the window's selection
            // themselves (menu.rs); opening and the rest go to each
            // selected object.
            if matches!(id, WPMENUID_COPY | WPMENUID_MOVE | WPMENUID_CREATESHADOW | WPMENUID_DELETE | WPMENUID_CREATEANOTHER | MENUID_RENAME) || (crate::lazy::WPMENUID_PICKUP..=crate::lazy::WPMENUID_PUTDOWN_CANCEL).contains(&id) {
                obj::call(m::WPObject::wpMenuItemSelected, &[first, frame as usize, id as usize]);
            } else {
                for o in sel {
                    obj::call(m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]);
                }
            }
        }
    }
}

/// Ctrl+/ and Ctrl+\ in a folder window: select and deselect all.
fn select_keys(w: usize, a: u32, b: u32) -> bool {
    if a & KC_CTRL == 0 || a & KC_KEYUP != 0 {
        return false;
    }
    // The character, or (Ctrl may leave none) the scan code of / and \.
    let (ch, scan) = (if a & KC_CHAR != 0 { b & 0xff } else { 0 }, a >> 24);
    if ch == 0x2f || (ch == 0 && scan == 0x35) {
        select_all(w, true);
    } else if ch == 0x5c || (ch == 0 && scan == 0x2b) {
        select_all(w, false);
    } else {
        return false;
    }
    true
}

// ---- The window procedure ----

extern "C" fn client_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_MENUEND => {
            menu_down(b);
            0
        }
        WM_INITMENU if (crate::menu::WPMENUID_FOLDERPULLDOWN..=crate::menu::WPMENUID_HELPPULLDOWN).contains(&(a & 0xffff)) => {
            if let Some(w) = find_client(h) {
                init_pulldown(w, a & 0xffff, b);
            }
            0
        }
        // F1 reached the frame, whose help instance has no help table:
        // help on the object with the cursor, or the view's object.
        crate::help::HM_ERROR if a == crate::help::HMERR_HELPTABLE_UNDEFINE => {
            let Some(w) = find_client(h) else { return 0 };
            let cnr = wins()[w].child;
            let cur = if cnr != 0 { send(cnr, CM_QUERYRECORDEMPHASIS, CMA_FIRST, CRA_CURSORED) } else { 0 };
            let o = if cur != 0 && cur != 0xffff_ffff { obj_of_rec(w, cur) } else { 0 };
            let o = if o != 0 { o } else { wins()[w].obj };
            if o != 0 {
                crate::help::show(o);
            }
            0
        }
        WM_SIZE => {
            if let Some(w) = find_client(h) {
                size_child(w);
            }
            0
        }
        WM_CONTROL if a & 0xffff == ID_CHILD => {
            let Some(w) = find_client(h) else { return 0 };
            if wins()[w].view == OPEN_SETTINGS {
                return 0;
            }
            match a >> 16 {
                CN_ENTER => {
                    // NOTIFYRECORDENTER: hwndCnr, fKey, pRecord.
                    let o = obj_of_rec(w, rd(b, 8));
                    if o != 0 && wins()[w].host != 0 {
                        if !explorer::enter(w, rd(b, 8), o) {
                            obj::call(m::WPObject::wpViewObject, &[o, wins()[w].child as usize, OPEN_DEFAULT as usize, 0]);
                        }
                    } else if o != 0 {
                        let (folder, frame) = (wins()[w].obj, wins()[w].frame);
                        obj::call(m::WPObject::wpViewObject, &[o, wins()[w].child as usize, OPEN_DEFAULT as usize, 0]);
                        // The folder's self-close setting.
                        crate::usermenu::opened_from(folder, frame, o);
                    }
                    0
                }
                CN_CONTEXTMENU => {
                    let o = obj_of_rec(w, b);
                    // A job view's own menu is its printer's.
                    let o = if o == 0 && wins()[w].owner != 0 { wins()[w].owner } else { o };
                    if o == 0 && wins()[w].obj == 0 {
                        return 0;
                    }
                    // Beside an Explorer's tree: the menu of the folder
                    // the window shows.
                    let host = wins()[w].host;
                    let w = if host != 0 && o == 0 { explorer::list_of(host).unwrap_or(w) } else { w };
                    let h = wins()[w].client;
                    if host != 0 {
                        explorer::set_active(host, h);
                    }
                    let (target, kind) = if o != 0 { (o, crate::menu::MENU_OBJECTPOPUP) } else { (wins()[w].obj, crate::menu::MENU_OPENVIEWPOPUP) };
                    let p = pointer_pos();
                    obj::call(m::WPObject::wpDisplayMenu, &[target, wins()[w].frame as usize, h as usize, &p as *const PointL as usize, kind as usize, 0]);
                    0
                }
                CN_EXPANDTREE_ => {
                    expand(w, b);
                    0
                }
                CN_COLLAPSETREE if wins()[w].host != 0 => {
                    explorer::collapsed(w, b);
                    0
                }
                // NOTIFYRECORDEMPHASIS: hwndCnr, pRecord, fEmphasisMask.
                CN_EMPHASIS if wins()[w].host != 0 => {
                    explorer::emphasis(w, rd(b, 4), rd(b, 8));
                    0
                }
                // F1: help on the object with the cursor, or the folder.
                CN_HELP => {
                    let o = obj_of_rec(w, b);
                    let o = if o != 0 { o } else { wins()[w].obj };
                    if o != 0 {
                        crate::help::show(o);
                    }
                    0
                }
                CN_INITDRAG => crate::dnd::begin(w, b),
                CN_PICKUP => {
                    crate::lazy::pick(w, obj_of_rec(w, rd(b, 4)));
                    1
                }
                CN_DRAGOVER | CN_DRAGAFTER => crate::dnd::drag_over(w, b, a >> 16 == CN_DRAGAFTER),
                CN_DROP => {
                    crate::dnd::drop(w, b);
                    0
                }
                CN_DRAGLEAVE | CN_DROPHELP => 0,
                CN_REALLOCPSZ => {
                    // CNREDITDATA: cb, hwndCnr, pRecord, pFieldInfo, ppszText, cbText.
                    let cb = rd(b, 20);
                    unsafe {
                        EDIT = alloc::vec![0u8; cb as usize + 1];
                        #[allow(static_mut_refs)]
                        wr(rd(b, 16), 0, EDIT.as_mut_ptr() as u32);
                    }
                    1
                }
                CN_ENDEDIT => {
                    let o = obj_of_rec(w, rd(b, 8));
                    let pp = rd(b, 16);
                    if o != 0 && pp != 0 {
                        let t = cstr(rd(pp, 0) as *const u8);
                        let t: Vec<u8> = t.into_iter().filter(|&c| c != b'\r').collect();
                        if !t.is_empty() && t != obj::title(o) {
                            let t = crate::delete::confirm_rename(o, &t);
                            let zt = z(&t);
                            obj::call(m::WPObject::wpSetTitle, &[o, zt.as_ptr() as usize]);
                        }
                        changed(o);
                    }
                    0
                }
                _ => 0,
            }
        }
        WM_DRAWITEM if a & 0xffff == ID_CHILD => find_client(h).map_or(0, |w| draw_item(w, b)),
        WM_COMMAND => {
            let (_menu, o) = unsafe { POPUP };
            unsafe { POPUP = (0, 0) };
            // The folder window's menu bar.
            if o == 0 && unsafe { BAR.0 } == h {
                if let Some(w) = find_client(h) {
                    bar_command(w, a & 0xffff);
                }
                return 0;
            }
            if o != 0 {
                let w = find_client(h);
                if w.is_some_and(|w| shown_folder(w) == o && view_command(w, a & 0xffff)) {
                    return 0;
                }
                let frame = w.map_or(0, |w| wins()[w].frame);
                obj::call(m::WPObject::wpMenuItemSelected, &[o, frame as usize, (a & 0xffff) as usize]);
            }
            0
        }
        crate::find::WM_FIND_DONE => {
            crate::find::done(h, a);
            0
        }
        WM_RS2_POWER => {
            crate::shutdown::ask();
            0
        }
        WM_RS2_MINWINDOW => {
            crate::minwin::changed(a, b != 0);
            0
        }
        crate::delete::WM_DELETE_PENDING => {
            crate::delete::run_pending();
            0
        }
        WM_TIMER if a == crate::obj::TID_LAZY => {
            crate::obj::flush_dirty();
            0
        }
        WM_TIMER if a == crate::minwin::TID_MINWATCH => {
            crate::minwin::check();
            0
        }
        WM_TIMER if a == crate::sharing::TID_LOGON => {
            crate::sharing::logon_due();
            0
        }
        WM_TIMER if a == crate::reader::TID_READ => {
            crate::reader::tick();
            0
        }
        WM_TIMER if a == crate::fs::TID_SYNC => {
            crate::fs::watch_drives();
            crate::fs::sync_open_folders();
            crate::launch::tick();
            0
        }
        WM_TIMER if a == crate::hwmgr::TID_HWMGR => {
            crate::hwmgr::tick();
            0
        }
        WM_TIMER if a == crate::printer::TID_JOBS => {
            crate::printer::tick();
            0
        }
        WM_TIMER if a == crate::desktop::TID_AUTOLOCK => {
            crate::desktop::auto_tick();
            0
        }
        WM_TIMER if a == crate::shutdown::TID_SHUTDOWN => {
            crate::shutdown::tick();
            0
        }
        // A Drop chosen from a menu (DrgLazyDrop), and the end of a lazy
        // drag of this view's objects (lazy.rs).
        DM_DROP => crate::lazy::client_drop(h, a),
        crate::lazy::DM_DROPNOTIFY => crate::lazy::drop_notify(h, a, b),
        DM_RENDERPREPARE => 1,
        DM_ENDCONVERSATION => 0,
        DM_DRAGOVERNOTIFY => 0,
        WM_CLOSE => {
            if let Some(w) = find_client(h) {
                if !wins()[w].desktop {
                    let f = wins()[w].frame;
                    close_frame(f);
                }
            }
            0
        }
        WM_PAINT => {
            let mut r = RectL::default();
            unsafe {
                let hps = WinBeginPaint(h, 0, &mut r);
                WinFillRect(hps, &r, 15);
                WinEndPaint(hps);
            }
            0
        }
        _ => unsafe { WinDefWindowProc(h, msg, a, b) },
    }
}

/// Start editing a record's title in place.
pub fn rename(w: usize, o: usize) {
    // The one with the cursor, where a tree has the object twice.
    let cur = send(wins()[w].child, CM_QUERYRECORDEMPHASIS, CMA_FIRST, CRA_CURSORED);
    let rec = if obj_of_rec(w, cur) == o { cur } else { record_of(w, o) };
    if rec == 0 {
        return;
    }
    // CNREDITDATA: cb, hwndCnr, pRecord, pFieldInfo, ppszText, cbText, id.
    let ed: [u32; 7] = [28, wins()[w].child, rec, 0, 0, 0, 0];
    send(wins()[w].child, CM_OPENEDIT, ed.as_ptr() as u32, 0);
}
