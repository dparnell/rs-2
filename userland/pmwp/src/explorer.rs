//! The Explorer view (rs2's own; IBM's shell has none): one window to go
//! through all of the file system. A tree on the left has the Drives
//! folder, the desktop and the Network folder; a details view on the
//! right shows the folder chosen in the tree. A folder opened on the
//! right (Enter, a double click) is shown there, not in a window of its
//! own, and the tree follows. Backspace goes to the folder above, Tab to
//! the other pane, and the bar between the panes can be dragged.
//!
//! Each pane is a view of its own (view.rs's `Win`, with the client
//! window its container is in, and `host` set), so drags, menus, direct
//! editing, reading in the background and following changes are those of
//! the other views. This module has the window around them: which folder
//! is shown, the tree's place for it, and the bar.

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::obj::{self, OPEN_DETAILS, OPEN_TREE};
use crate::pm::*;
use crate::util::{prf_read, prf_write, ui, HINI_USER};
use crate::view::{self, wins};
use crate::{abs, wps};

pub const CLASS: &[u8] = b"WPS_Explorer\0";
const ID_TREE: u32 = 1;
const ID_LIST: u32 = 2;

/// The tree's cursor moved: its folder is shown.
const WM_GO: u32 = WM_USER + 0x520;
/// The folder shown went: the one put in its place is read.
const WM_REFILL: u32 = WM_USER + 0x521;
/// The window got the focus: the pane that had it last takes it.
const WM_FOCUS: u32 = WM_USER + 0x522;

const CM_COLLAPSETREE: u32 = 0x034e;
const CM_QUERYVIEWPORTRECT: u32 = 0x0344;
const CM_SCROLLWINDOW: u32 = 0x0347;
const CMA_WINDOW: u32 = 0x0002;
const CMA_VERTICAL: u32 = 0x0400;
const SPTR_SIZEWE: i32 = 8;

struct Exp {
    frame: u32,
    /// The frame's client.
    host: u32,
    /// The panes' client windows.
    tree: u32,
    list: u32,
    /// The one of them the user works in.
    active: u32,
    /// The tree's width.
    left: i32,
    /// The bar is dragged: the pointer's distance from its left edge.
    drag: Option<i32>,
    /// Counts where the user went (follow).
    seq: u32,
}

static mut EXPS: Vec<Exp> = Vec::new();
static mut CLASS_DONE: bool = false;

fn exps() -> &'static mut Vec<Exp> {
    unsafe { &mut *(&raw mut EXPS) }
}

fn exp(host: u32) -> Option<&'static mut Exp> {
    exps().iter_mut().find(|e| e.host == host)
}

fn bar_width() -> i32 {
    ui(5)
}

fn drives() -> usize {
    wps::object_from_location(b"<WP_DRIVES>")
}

/// The tree's top level.
fn roots() -> Vec<usize> {
    let mut v: Vec<usize> = Vec::new();
    for id in [&b"<WP_DRIVES>"[..], b"<WP_DESKTOP>", b"<WP_NETWORK>"] {
        let o = wps::object_from_location(id);
        if o != 0 && wps::is(o, "WPFolder") && !v.contains(&o) {
            v.push(o);
        }
    }
    v
}

// ---- The window ----

pub fn open(folder: usize) -> u32 {
    unsafe {
        if !CLASS_DONE {
            WinRegisterClass(view::hab(), CLASS.as_ptr(), host_proc, 0, 4);
            CLASS_DONE = true;
        }
    }
    let (frame, host) = view::new_frame(&title(folder), false, CLASS);
    if frame == 0 {
        return 0;
    }
    if crate::usermenu::system_menu_bar() {
        view::add_menu_bar(frame);
    }
    let top = match drives() {
        0 => folder,
        d => d,
    };
    let tree = view::add_pane(frame, host, ID_TREE, top, OPEN_TREE);
    let list = view::add_pane(frame, host, ID_LIST, folder, OPEN_DETAILS);
    let left = prf_read(HINI_USER, b"PM_Workplace", b"ExplorerTree")
        .and_then(|v| Some(i32::from_le_bytes(v.get(..4)?.try_into().ok()?)))
        .unwrap_or(ui(200));
    exps().push(Exp { frame, host, tree, list, active: tree, left, drag: None, seq: 0 });
    let (sw, sh) = screen();
    view::place(frame, wins().len() as i32, sw * 3 / 4, sh * 3 / 5);
    layout(host);
    if let Some(w) = view::find_client(tree) {
        view::fill(w);
    }
    show(host, folder, true);
    view::activate(frame);
    post(host, WM_FOCUS, 0, 0);
    frame
}

/// A window goes (its frame is about to).
pub fn forget(frame: u32) {
    exps().retain(|e| e.frame != frame);
}

/// The folder's path, so that the title says where one is; the title of
/// those of the top level.
fn title(folder: usize) -> Vec<u8> {
    let mut t = match wps::path_of(folder) {
        Some(p) if !roots().contains(&folder) => p,
        _ => view::line_title(folder),
    };
    t.extend_from_slice(b" - Explorer View");
    t
}

pub fn set_title(host: u32, reading: bool) {
    let Some(e) = exp(host) else { return };
    let mut t = title(shown(host));
    if reading {
        t.extend_from_slice(b" (reading)");
    }
    let t = z(&t);
    unsafe { WinSetWindowText(e.frame, t.as_ptr()) };
}

/// A folder was renamed: it can be in any of the paths shown.
pub fn retitle() {
    let hosts: Vec<u32> = exps().iter().map(|e| e.host).collect();
    for h in hosts {
        set_title(h, crate::reader::reading(shown(h)));
    }
}

fn layout(host: u32) {
    let Some(e) = exp(host) else { return };
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(host, &mut r) };
    let bar = bar_width();
    let left = e.left.min(r.r - bar - ui(80)).max(ui(60)).min((r.r - bar).max(0));
    let (tree, list) = (e.tree, e.list);
    unsafe {
        WinSetWindowPos(tree, 0, 0, 0, left, r.t, SWP_SIZE | SWP_MOVE);
        WinSetWindowPos(list, 0, left + bar, 0, (r.r - left - bar).max(0), r.t, SWP_SIZE | SWP_MOVE);
        WinInvalidateRect(host, core::ptr::null(), 0);
    }
}

// ---- What is shown ----

/// The folder a window shows (0: it is gone).
pub fn shown(host: u32) -> usize {
    exp(host).and_then(|e| view::find_client(e.list)).map_or(0, |w| wins()[w].obj)
}

/// The details pane.
pub fn list_of(host: u32) -> Option<usize> {
    view::find_client(exp(host)?.list)
}

/// The pane menus and commands of the window are for.
pub fn active_of(host: u32) -> Option<usize> {
    view::find_client(exp(host)?.active)
}

pub fn set_active(host: u32, client: u32) {
    if let Some(e) = exp(host) {
        e.active = client;
    }
}

/// Show `folder` in the details pane, and its place in the tree.
fn show(host: u32, folder: usize, force: bool) {
    let Some(w) = list_of(host) else { return };
    let old = wins()[w].obj;
    if old == folder && !force {
        return;
    }
    wins()[w].obj = folder;
    set_title(host, false);
    send(wins()[w].frame, 0x0047, obj::call(m::WPObject::wpQueryIcon, &[folder]) as u32, 0);
    view::show_content(w);
    // Back up: the cursor is on the folder one comes from.
    if let Some(w) = list_of(host) {
        let r = view::record_of(w, old);
        if old != folder && r != 0 {
            // (A container selects the first record it gets.)
            view::select_all(w, false);
            send(wins()[w].child, CM_SETRECORDEMPHASIS, r, mp(1, CRA_SELECTED | CRA_CURSORED));
            reveal(wins()[w].child, r);
        }
    }
    select(host);
}

/// Whether a folder's content can be shown here: not one whose class
/// opens in a way of its own.
fn in_place(folder: usize) -> bool {
    unsafe extern "C" {
        #[link_name = "SOM.61"]
        fn somResolveByName(obj: usize, name: *const u8) -> usize;
    }
    if wps::is(folder, "WPSharedDir") {
        return !crate::connections::is_queue(folder);
    }
    unsafe { somResolveByName(folder, b"wpOpen\0".as_ptr()) == crate::fs::open_method() }
}

/// Go into an object: a folder, a drive, or a shadow of one. False if it
/// is something else.
fn follow(host: u32, o: usize) -> bool {
    let Some(e) = exp(host) else { return true };
    e.seq = e.seq.wrapping_add(1);
    let seq = e.seq;
    let f = view::tree_folder(o);
    // A share's root is waited for with the messages going on: the window
    // may be closed, or the user on to something else.
    if exp(host).is_none_or(|e| e.seq != seq) {
        return true;
    }
    if f == 0 || !in_place(f) {
        return false;
    }
    if f != shown(host) {
        let t = if wps::is(o, "WPShadow") { abs::linked(o) } else { o };
        let frame = list_of(host).map_or(0, |w| wins()[w].frame);
        if wps::is(t, "WPDisk") && !abs::ask_ready(t, frame) {
            // The tree's cursor goes back to what is shown.
            select(host);
        } else {
            show(host, f, false);
        }
    }
    true
}

/// Enter or a double click in a pane. False: the object opens as it does
/// elsewhere.
pub fn enter(w: usize, rec: u32, o: usize) -> bool {
    if wins()[w].view == OPEN_TREE {
        let on = rd(rec, R_ATTR) & CRA_EXPANDED != 0;
        send(wins()[w].child, if on { CM_COLLAPSETREE } else { CM_EXPANDTREE }, rec, 0);
        return true;
    }
    !crate::templates::is_template(o) && follow(wins()[w].host, o)
}

/// To the folder above: in the tree, the one the folder shown is under.
pub fn up(host: u32) {
    let Some(w) = exp(host).and_then(|e| view::find_client(e.tree)) else { return };
    let cur = cursor(w);
    let parent = wins()[w].recs.iter().find(|r| r.rec == cur).map_or(0, |r| r.parent);
    if parent != 0 {
        send(wins()[w].child, CM_SETRECORDEMPHASIS, parent, mp(1, CRA_SELECTED | CRA_CURSORED));
        reveal(wins()[w].child, parent);
        return;
    }
    let p = obj::folder_of(shown(host));
    if p != 0 {
        show(host, p, false);
    }
}

/// The keys of the panes' containers that are the window's.
pub fn key(w: usize, vk: u32) -> bool {
    const VK_BACKSPACE: u32 = 0x05;
    const VK_TAB: u32 = 0x06;
    let (host, client) = (wins()[w].host, wins()[w].client);
    match vk {
        VK_BACKSPACE => up(host),
        VK_TAB => {
            let Some(e) = exp(host) else { return false };
            e.active = if client == e.tree { e.list } else { e.tree };
            focus(host);
        }
        _ => return false,
    }
    true
}

fn focus(host: u32) {
    if let Some(w) = active_of(host) {
        unsafe { WinSetFocus(HWND_DESKTOP, wins()[w].child) };
    }
}

// ---- The tree ----

/// The record with the cursor (0: none).
fn cursor(w: usize) -> u32 {
    match send(wins()[w].child, CM_QUERYRECORDEMPHASIS, CMA_FIRST, CRA_CURSORED) {
        0xffff_ffff => 0,
        r => r,
    }
}

/// Fill the tree: its top level, with the drives, and the way to the
/// folder shown.
pub fn fill_tree(w: usize) {
    let host = wins()[w].host;
    let client = wins()[w].client;
    let d = drives();
    let top: Vec<(usize, u32)> = roots().into_iter().map(|o| (o, 0)).collect();
    let made = view::insert_recs(w, &top);
    let under: Vec<(usize, u32)> = made.iter().map(|&r| (0, r)).collect();
    view::insert_recs(w, &under);
    if let Some(i) = top.iter().position(|t| t.0 == d) {
        if let Some(&r) = made.get(i) {
            send(wins()[w].child, CM_EXPANDTREE, r, 0);
        }
    }
    if view::find_client(client).is_some() {
        select(host);
    }
}

/// The cursor of the tree moved (CN_EMPHASIS).
pub fn emphasis(w: usize, rec: u32, mask: u32) {
    if wins()[w].view == OPEN_TREE && mask & CRA_CURSORED != 0 && rec != 0 && rd(rec, R_ATTR) & CRA_CURSORED != 0 {
        post(wins()[w].host, WM_GO, 0, 0);
    }
}

/// A folder of the tree was closed: a cursor below it comes up to it.
pub fn collapsed(w: usize, rec: u32) {
    let mut r = cursor(w);
    while r != 0 {
        r = wins()[w].recs.iter().find(|x| x.rec == r).map_or(0, |x| x.parent);
        if r == rec {
            send(wins()[w].child, CM_SETRECORDEMPHASIS, rec, mp(1, CRA_SELECTED | CRA_CURSORED));
            return;
        }
    }
}

fn go(host: u32) {
    let Some(w) = exp(host).and_then(|e| view::find_client(e.tree)) else { return };
    let o = view::obj_of_rec(w, cursor(w));
    if o != 0 && !follow(host, o) {
        select(host);
    }
}

/// Put the tree's cursor on the folder shown, opening those it is in. It
/// stays in the part of the tree the cursor is in where the folder is
/// there too (C:\Desktop is under its drive and at the top).
fn select(host: u32) {
    let folder = shown(host);
    let Some(w) = exp(host).and_then(|e| view::find_client(e.tree)) else { return };
    if folder == 0 {
        return;
    }
    let hits = |o: usize, f: usize| o != 0 && (o == f || view::stands_for(o, f));
    let cur = cursor(w);
    if hits(view::obj_of_rec(w, cur), folder) {
        return;
    }
    // The folder and those above it, up to one of the top level.
    let tops = roots();
    let mut chain = alloc::vec![folder];
    while chain.len() < 64 {
        let last = chain[chain.len() - 1];
        if tops.contains(&last) {
            break;
        }
        let p = match obj::folder_of(last) {
            0 if wps::is(last, "WPRootFolder") => drives(),
            p => p,
        };
        if p == 0 || chain.contains(&p) {
            break;
        }
        chain.push(p);
    }
    let place = |o: usize| chain.iter().position(|&f| hits(o, f));
    // From the cursor up, else the nearest there is.
    let mut start = None;
    let mut r = cur;
    while let Some(x) = wins()[w].recs.iter().find(|x| r != 0 && x.rec == r) {
        if let Some(i) = place(x.obj) {
            start = Some((i, r));
            break;
        }
        r = x.parent;
    }
    let start = start.or_else(|| wins()[w].recs.iter().filter(|x| x.obj != 0 && !wps::is(x.obj, "WPShadow")).filter_map(|x| Some((place(x.obj)?, x.rec))).min_by_key(|s| s.0));
    // A folder that is nowhere in it (a server's, without the Network
    // folder) comes to the top level.
    let (mut i, mut rec) = match start {
        Some(s) => s,
        None => match insert(w, folder, 0) {
            0 => return,
            r => (0, r),
        },
    };
    let cnr = wins()[w].child;
    let expand = |r: u32| {
        if rd(r, R_ATTR) & CRA_EXPANDED == 0 {
            send(cnr, CM_EXPANDTREE, r, 0);
        }
    };
    let mut p = rec;
    while let Some(x) = wins()[w].recs.iter().find(|x| x.rec == p).map(|x| x.parent).filter(|&x| x != 0) {
        expand(x);
        p = x;
    }
    while i > 0 {
        i -= 1;
        expand(rec);
        let f = chain[i];
        rec = match wins()[w].recs.iter().find(|x| x.parent == rec && hits(x.obj, f)).map(|x| x.rec) {
            Some(r) => r,
            // Its folder is still being read, or does not show it.
            None => match insert(w, f, rec) {
                0 => return,
                r => r,
            },
        };
    }
    send(cnr, CM_SETRECORDEMPHASIS, rec, mp(1, CRA_SELECTED | CRA_CURSORED));
    reveal(cnr, rec);
}

/// A folder's record in the tree, with its placeholder.
fn insert(w: usize, folder: usize, parent: u32) -> u32 {
    let Some(&r) = view::insert_recs(w, &[(folder, parent)]).first() else { return 0 };
    view::insert_recs(w, &[(0, r)]);
    r
}

/// Scroll a container so that a record is in sight.
fn reveal(cnr: u32, rec: u32) {
    // QUERYRECORDRECT: cb, pRecord, fRightSplitWindow, fsExtent.
    let q: [u32; 4] = [16, rec, 0, CMA_TEXT];
    let (mut r, mut v) = (RectL::default(), RectL::default());
    if send(cnr, CM_QUERYRECORDRECT, &mut r as *mut RectL as u32, q.as_ptr() as u32) == 0
        || send(cnr, CM_QUERYVIEWPORTRECT, &mut v as *mut RectL as u32, mp(CMA_WINDOW, 0)) == 0
    {
        return;
    }
    let dy = if r.t > v.t {
        v.t - r.t
    } else if r.b < v.b {
        v.b - r.b
    } else {
        return;
    };
    send(cnr, CM_SCROLLWINDOW, CMA_VERTICAL, dy as u32);
}

// ---- Following changes ----

/// `o` leaves `folder` (0: it goes): windows that show it, or something
/// in it, go to where it was.
pub fn removed(folder: usize, o: usize) {
    let hosts: Vec<u32> = exps().iter().map(|e| e.host).collect();
    for h in hosts {
        let cur = shown(h);
        if cur == 0 || !crate::dnd::within(cur, o) {
            continue;
        }
        let to = if folder != 0 { folder } else { obj::folder_of(o) };
        leave(h, to);
    }
}

/// The folder shown is going: `to` (0: the drives) comes in its place,
/// once what is happening now is over.
pub fn leave(host: u32, to: usize) {
    let to = if to != 0 { to } else { drives() };
    let Some(w) = list_of(host) else { return };
    if to == 0 {
        post(wins()[w].frame, WM_CLOSE, 0, 0);
        return;
    }
    view::clear(w);
    wins()[w].obj = to;
    post(host, WM_REFILL, 0, 0);
}

// ---- The window procedure ----

extern "C" fn host_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    let x = a as u16 as i16 as i32;
    match msg {
        WM_SIZE => {
            layout(h);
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
        // Only the bar is not covered by the panes.
        WM_MOUSEMOVE => {
            unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_SIZEWE, 0)) };
            if let Some(e) = exp(h) {
                if let Some(d) = e.drag {
                    let mut r = RectL::default();
                    unsafe { WinQueryWindowRect(h, &mut r) };
                    let left = (x - d).min(r.r - bar_width() - ui(80)).max(ui(60));
                    if left != e.left {
                        e.left = left;
                        layout(h);
                    }
                }
            }
            1
        }
        WM_BUTTON1DOWN => {
            if let Some(e) = exp(h) {
                let mut r = RectL::default();
                unsafe {
                    WinQueryWindowRect(e.tree, &mut r);
                    WinSetCapture(HWND_DESKTOP, h);
                }
                e.left = r.r;
                e.drag = Some(x - r.r);
            }
            1
        }
        WM_BUTTON1UP => {
            if let Some(e) = exp(h) {
                if e.drag.take().is_some() {
                    unsafe { WinSetCapture(HWND_DESKTOP, 0) };
                    prf_write(HINI_USER, b"PM_Workplace", b"ExplorerTree", Some(&e.left.to_le_bytes()));
                }
            }
            1
        }
        WM_SETFOCUS => {
            if b & 0xffff != 0 {
                post(h, WM_FOCUS, 0, 0);
            }
            0
        }
        WM_FOCUS => {
            // Not if another window has it by now.
            let f = unsafe { WinQueryFocus(HWND_DESKTOP) };
            if f == h || exp(h).is_some_and(|e| f == e.frame) {
                focus(h);
            }
            0
        }
        WM_GO => {
            go(h);
            0
        }
        WM_REFILL => {
            let f = shown(h);
            if f != 0 {
                show(h, f, true);
            }
            0
        }
        // The menu bar is for the folder shown and what is selected in it.
        view::WM_INITMENU | view::WM_MENUEND | WM_COMMAND => exp(h).map_or(0, |e| send(e.list, msg, a, b)),
        crate::help::HM_ERROR => exp(h).map_or(0, |e| send(e.active, msg, a, b)),
        WM_CLOSE => {
            if let Some(e) = exp(h) {
                view::close_frame(e.frame);
            }
            0
        }
        _ => unsafe { WinDefWindowProc(h, msg, a, b) },
    }
}

