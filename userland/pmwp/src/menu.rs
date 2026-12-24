//! Pop-up menus, as the Workplace Shell makes them: wpDisplayMenu builds
//! an object's menu from what wpFilterPopupMenu allows, lets the class
//! add its items (wpModifyPopupMenu, which calls wpInsertPopupMenuItems
//! with menus from its DLL) and shows it; the choice goes to
//! wpMenuItemSelected. The items have IBM's ids (WPMENUID_*), which
//! classes compiled for IBM's shell know.

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::methods;
use crate::obj::{self, OBJSTYLE_NOCOPY, OBJSTYLE_NODELETE, OBJSTYLE_NOLINK, OBJSTYLE_NOMOVE, OBJSTYLE_NOSETTINGS};
use crate::obj::{OPEN_CONTENTS, OPEN_DEFAULT, OPEN_DETAILS, OPEN_EXPLORER, OPEN_RUNNING, OPEN_SETTINGS, OPEN_TREE};
use crate::pm::*;
use crate::view;
use crate::wps::{self, Impl};

unsafe extern "C" {
    #[link_name = "PMWIN.778"]
    fn WinLoadMenu(owner: u32, hmod: u32, id: u32) -> u32;
}

pub const MENU_OBJECTPOPUP: u32 = 1;
pub const MENU_OPENVIEWPOPUP: u32 = 2;
/// rs2's own: an object the LaunchPad or the WarpCenter holds. They keep
/// handles where IBM's keep shadows: the menu is as a shadow's, and no
/// item in it but Original's moves or deletes the object itself.
pub const MENU_LINKPOPUP: u32 = 0x100;

pub const CTXT_NEW: u32 = 0x0001;
pub const CTXT_OPEN: u32 = 0x0002;
pub const CTXT_SETTINGS: u32 = 0x0010;
pub const CTXT_HELP: u32 = 0x0040;
pub const CTXT_DELETE: u32 = 0x0080;
pub const CTXT_COPY: u32 = 0x0100;
pub const CTXT_MOVE: u32 = 0x0200;
pub const CTXT_SHADOW: u32 = 0x0400;
pub const CTXT_PROGRAM: u32 = 0x0800;
pub const CTXT_ICON: u32 = 0x1000;
pub const CTXT_TREE: u32 = 0x2000;
pub const CTXT_DETAILS: u32 = 0x4000;
pub const CTXT_FIND: u32 = 0x008000;
pub const CTXT_ARRANGE: u32 = 0x020000;
pub const CTXT_SORT: u32 = 0x040000;
pub const CTXT_REFRESH: u32 = 0x400000;

pub const WPMENUID_OPEN: u32 = 1;
pub const WPMENUID_FIND: u32 = 8;
pub const WPMENUID_SORT: u32 = 5;
pub const WPMENUID_CREATEANOTHER: u32 = 101;
pub const WPMENUID_MOVE: u32 = 107;
pub const WPMENUID_COPY: u32 = 108;
pub const WPMENUID_DELETE: u32 = 109;
pub const WPMENUID_PROPERTIES: u32 = 112;
pub const WPMENUID_TREE: u32 = 123;
pub const WPMENUID_PROGRAM: u32 = 132;
pub const WPMENUID_ICON: u32 = 303;
pub const WPMENUID_DETAILS: u32 = 304;
pub const WPMENUID_ARRANGE: u32 = 309;
pub const WPMENUID_CREATESHADOW: u32 = 316;
pub const WPMENUID_REFRESH: u32 = 503;
pub const WPMENUID_SHUTDOWN: u32 = 704;
pub const WPMENUID_LOCKUP: u32 = 705;
pub const WPMENUID_HELP: u32 = 2;
pub const WPMENUID_HELP_FOR_HELP: u32 = 601;
pub const WPMENUID_EXTENDEDHELP: u32 = 602;
pub const WPMENUID_HELPKEYS: u32 = 603;
pub const WPMENUID_HELPINDEX: u32 = 604;
pub const WPMENUID_VIEW: u32 = 104;
pub const WPMENUID_CLOSE: u32 = 120;
pub const WPMENUID_SYSTEMSETUP: u32 = 713;
pub const WPMENUID_LOCKEDINPLACE: u32 = 730;
pub const WPMENUID_LOCKEDINPLACEYES: u32 = 731;
pub const WPMENUID_LOCKEDINPLACENO: u32 = 732;
pub const WPMENUID_WINDOWLIST: u32 = 728;
// rs2's own ids, below the user's items'.
const WPMENUID_PRODINFO: u32 = 0x6430;
const MENUID_ORIGINAL: u32 = 0x6431;
const MENUID_LOCATE: u32 = 0x6432;
const MENUID_COPYORIGINAL: u32 = 0x6433;
const MENUID_DELETEORIGINAL: u32 = 0x6434;
/// Rename: the title's entry field opens (F2 and Alt+click do it too).
pub const MENUID_RENAME: u32 = 0x6400;
/// Open as: the Power object's and the Spooler's own views.
pub const MENUID_FULLSTATUS: u32 = 0x6435;
pub const MENUID_PORTVIEW: u32 = 0x6436;
pub const MENUID_ALLJOBSVIEW: u32 = 0x6437;
/// Open as: a file's associated programs, and the System Editor.
const MENUID_OPENWITH: u32 = 0x64c0;
const OPENWITH_MAX: u32 = 24;
const MENUID_OPENEDITOR: u32 = MENUID_OPENWITH + OPENWITH_MAX;
/// Open as for .ISO files: mount it as a drive, or open the drive it is.
const MENUID_MOUNT: u32 = 0x643c;
/// rs2's own view: Open as Explorer view, and a window changed to it.
pub const MENUID_EXPLORER: u32 = 0x643d;
pub const MENUID_CHANGETOEXPLORER: u32 = 0x643e;
/// Create another's Default, and from the class's templates.
const MENUID_CREATEDEFAULT: u32 = 0x6440;
const MENUID_CREATEFROM: u32 = 0x6441;
/// The Window submenu's items, MENUID_WINDOW + the index here.
const MENUID_WINDOW: u32 = 0x6461;
/// SC_RESTORE, SC_MOVE, SC_SIZE, SC_MINIMIZE, SC_MAXIMIZE, SC_HIDE,
/// SC_CLOSE, SC_TASKMANAGER.
const WINDOW_COMMANDS: [u32; 8] = [0x8008, 0x8001, 0x8000, 0x8002, 0x8003, 0x802a, 0x8004, 0x8011];
const WPMENUID_PRINT: u32 = 3;
const CTXT_PRINT: u32 = 0x0020;

const MM_INSERTITEM: u32 = 0x0180;
const MM_QUERYITEM: u32 = 0x0182;
const MM_QUERYITEMCOUNT: u32 = 0x0184;
const MM_QUERYITEMTEXT: u32 = 0x018b;
const MM_QUERYITEMTEXTLENGTH: u32 = 0x018c;
const MM_ITEMIDFROMPOSITION: u32 = 0x0190;

/// wpFilterPopupMenu: what the menu offers (less what the object's
/// style forbids).
extern "C" fn wpFilterPopupMenu(o: usize, flags: u32, _cnr: u32, _multi: u32) -> u32 {
    let style = obj::call(m::WPObject::wpQueryStyle, &[o]) as u32;
    let mut f = flags;
    for (bit, ctxt) in [
        (OBJSTYLE_NODELETE, CTXT_DELETE),
        (OBJSTYLE_NOCOPY, CTXT_COPY),
        (OBJSTYLE_NOMOVE, CTXT_MOVE),
        (OBJSTYLE_NOLINK, CTXT_SHADOW),
        (OBJSTYLE_NOSETTINGS, CTXT_SETTINGS),
    ] {
        if style & bit != 0 {
            f &= !ctxt;
        }
    }
    f
}

extern "C" fn wpModifyPopupMenu(_o: usize, _menu: u32, _cnr: u32, _pos: u32) -> u32 {
    1
}

/// MENUITEM: iPosition, afStyle, afAttribute, id, hwndSubMenu, hItem.
#[repr(C)]
#[derive(Default)]
struct MenuItem {
    pos: i16,
    style: u16,
    attr: u16,
    id: u16,
    sub: u32,
    item: u32,
}

/// wpInsertPopupMenuItems: the items of a menu in a module, put in the
/// menu at a position (or in the submenu `sub_id` of the menu).
extern "C" fn wpInsertPopupMenuItems(_o: usize, menu: u32, pos: u32, hmod: u32, menu_id: u32, sub_id: u32) -> u32 {
    let from = unsafe { WinLoadMenu(HWND_DESKTOP, hmod, menu_id) };
    if from == 0 {
        return 0;
    }
    let mut target = menu;
    if sub_id != 0 {
        let mut mi = MenuItem::default();
        if send(menu, MM_QUERYITEM, mp(sub_id, 1), &mut mi as *mut MenuItem as u32) != 0 && mi.sub != 0 {
            target = mi.sub;
        }
    }
    let n = send(from, MM_QUERYITEMCOUNT, 0, 0);
    let mut at = pos as i16;
    for i in 0..n {
        let id = send(from, MM_ITEMIDFROMPOSITION, i, 0) & 0xffff;
        let mut mi = MenuItem::default();
        send(from, MM_QUERYITEM, mp(id, 0), &mut mi as *mut MenuItem as u32);
        let len = send(from, MM_QUERYITEMTEXTLENGTH, id, 0) & 0xffff;
        let mut text = alloc::vec![0u8; len as usize + 1];
        send(from, MM_QUERYITEMTEXT, mp(id, len + 1), text.as_mut_ptr() as u32);
        mi.pos = at;
        if at >= 0 {
            at += 1;
        }
        send(target, MM_INSERTITEM, &mi as *const MenuItem as u32, text.as_ptr() as u32);
    }
    1
}

fn is(o: usize, c: &str) -> bool {
    wps::is(o, c)
}

/// What an object's menus may offer (wpFilterPopupMenu).
fn filter_flags(o: usize) -> u32 {
    let all = CTXT_OPEN | CTXT_SETTINGS | CTXT_HELP | CTXT_DELETE | CTXT_COPY | CTXT_MOVE | CTXT_SHADOW | CTXT_PROGRAM | CTXT_ICON | CTXT_TREE
        | CTXT_DETAILS | CTXT_ARRANGE | CTXT_REFRESH | CTXT_SORT | CTXT_NEW | CTXT_FIND | CTXT_PRINT;
    obj::call(m::WPObject::wpFilterPopupMenu, &[o, all as usize, 0, 0]) as u32
}

/// The items the object's class adds (wpModifyPopupMenu) and the user's
/// (the Menu page), after a separator. A shadow has its object's as well.
pub fn add_class_items(o: usize, menu: u32) {
    const MM_ITEMPOSITIONFROMID: u32 = 0x018f;
    let n = send(menu, MM_QUERYITEMCOUNT, 0, 0);
    let last = if n == 0 { 0 } else { send(menu, MM_ITEMIDFROMPOSITION, n - 1, 0) & 0xffff };
    obj::call(m::WPObject::wpModifyPopupMenu, &[o, menu as usize, 0, 0xffff]);
    let t = behind(o);
    if t != o {
        obj::call(m::WPObject::wpModifyPopupMenu, &[t, menu as usize, 0, 0xffff]);
    }
    if is(o, "WPFileSystem") {
        wps::call("WPFileSystem", m::WPFileSystem::wpAddUserItemsToPopupMenu, &[o, menu as usize, 0, 0xffff]);
    }
    if n == 0 {
        return;
    }
    let at = (send(menu, MM_ITEMPOSITIONFROMID, mp(last, 0), 0) & 0xffff) + 1;
    if at > 0xffff || at >= send(menu, MM_QUERYITEMCOUNT, 0, 0) {
        return;
    }
    // The class's own may start with one.
    let mut mi = MenuItem::default();
    let id = send(menu, MM_ITEMIDFROMPOSITION, at, 0) & 0xffff;
    send(menu, MM_QUERYITEM, mp(id, 0), &mut mi as *mut MenuItem as u32);
    if mi.style & MIS_SEPARATOR == 0 {
        let sep = MenuItem { pos: at as i16, style: MIS_SEPARATOR, id: 0xffff, ..Default::default() };
        send(menu, MM_INSERTITEM, &sep as *const MenuItem as u32, b"\0".as_ptr() as u32);
    }
}

/// An object's whole pop-up menu: (menu, its first item that can be
/// chosen).
fn build(o: usize, kind: u32) -> Option<(u32, Option<u32>)> {
    let items = popup_items(o, kind);
    let first = items.iter().find_map(|i| match i {
        Menu::Item(id, _, true) | Menu::SubId(id, _, _) | Menu::Cond(id, _, _, _) => Some(*id as u32),
        _ => None,
    });
    let menu = popup_menu(&items);
    if menu == 0 {
        return None;
    }
    add_class_items(o, menu);
    // The window's own commands come last.
    let frame = crate::arrange::menu_frame();
    if kind == MENU_OPENVIEWPOPUP && frame != 0 && !is(o, "WPDesktop") {
        append(menu, &[Menu::Sep, window_menu(frame), Menu::Sep, Menu::Item(WPMENUID_CLOSE as u16, b"Clos~e", true)]);
    }
    Some((menu, first))
}

fn pop_up(menu: u32, first: Option<u32>, client: u32, p: PointL) {
    unsafe { WinPopupMenu(HWND_DESKTOP, client, menu, p.x, p.y, first.unwrap_or(0), if first.is_some() { PU_SELECTITEM } else { 0 } | PU_HCONSTRAIN | PU_VCONSTRAIN | PU_KEYBOARD | PU_MOUSEBUTTON1 | PU_MOUSEBUTTON2) };
}

/// An object's pop-up menu in a window that is no folder view (the
/// LaunchPad, the WarpCenter), with `extra` items of the window's own.
/// The choice comes to `client` as WM_COMMAND; `selected` takes it.
pub fn show_in(o: usize, client: u32, frame: u32, kind: u32, extra: &[Menu]) -> u32 {
    crate::arrange::set_menu_client(client);
    crate::arrange::set_own_frame(frame);
    let made = build(o, kind);
    crate::arrange::set_own_frame(0);
    let Some((menu, first)) = made else { return 0 };
    if !extra.is_empty() {
        append(menu, &[Menu::Sep]);
        append(menu, extra);
    }
    pop_up(menu, first, client, pointer_pos());
    menu
}

/// wpDisplayMenu(hwndOwner, hwndClient, pptl, ulMenuType, ulReserved).
extern "C" fn wpDisplayMenu(o: usize, _owner: u32, client: u32, ptl: *const PointL, kind: u32, _res: u32) -> u32 {
    crate::arrange::set_menu_client(client);
    let Some((menu, first)) = build(o, kind) else { return 0 };
    let old = unsafe { view::POPUP.0 };
    if old != 0 {
        unsafe { WinDestroyWindow(old) };
    }
    unsafe { view::POPUP = (menu, o) };
    let p = if ptl.is_null() { pointer_pos() } else { unsafe { *ptl } };
    view::menu_up(client, o, kind == MENU_OPENVIEWPOPUP, menu);
    pop_up(menu, first, client, p);
    menu
}

/// What a menu is about: an object, or the object its shadow stands for.
fn behind(o: usize) -> usize {
    let t = if is(o, "WPShadow") { crate::abs::linked(o) } else { 0 };
    if t != 0 { t } else { o }
}

/// The titles of a file's programs, in the Open as submenu being shown.
static mut PROGRAMS: Vec<Vec<u8>> = Vec::new();

/// Open as, for files: the programs associated with them; a command file
/// can be edited too.
#[allow(static_mut_refs)]
fn file_items(t: usize) -> Vec<Menu<'static>> {
    let mut v = Vec::new();
    if !is(t, "WPDataFile") {
        return v;
    }
    let p = wps::path_of(t).unwrap_or_default();
    if crate::lnk::is_shortcut(&p) {
        v.push(Menu::Item(WPMENUID_PROGRAM as u16, &b"~Program"[..], true));
        return v;
    }
    let mut progs = crate::fs::programs_for(t);
    progs.truncate(OPENWITH_MAX as usize);
    unsafe { PROGRAMS = progs.iter().map(|&x| obj::title(x).into_iter().map(|c| if c == b'\n' { b' ' } else { c }).collect()).collect() };
    for (i, name) in unsafe { PROGRAMS.iter() }.enumerate() {
        v.push(Menu::Item((MENUID_OPENWITH + i as u32) as u16, name.as_slice(), true));
    }
    if crate::iso::is_iso(&p) {
        let on = os2::image::drive_of(&p).is_some();
        v.push(Menu::Item(MENUID_MOUNT as u16, if on { &b"~Mounted drive"[..] } else { b"~Mount as a drive..." }, true));
    }
    let up = p.to_ascii_uppercase();
    if v.is_empty() && (!is(t, "WPProgramFile") || up.ends_with(b".CMD") || up.ends_with(b".BAT")) {
        v.push(Menu::Item(MENUID_OPENEDITOR as u16, b"OS/2 System ~Editor", true));
    }
    v
}

/// Open as: the views an object has, the default one for the item itself.
fn open_menu(o: usize, flags: u32) -> Option<Menu<'static>> {
    let t = behind(o);
    let mut open: Vec<Menu> = Vec::new();
    // A drive's views are its root folder's.
    if is(t, "WPFolder") || is(t, "WPDisk") {
        for (bit, id, text) in [
            (CTXT_ICON, WPMENUID_ICON, &b"~Icon view"[..]),
            (CTXT_TREE, WPMENUID_TREE, b"~Tree view"),
            (CTXT_DETAILS, WPMENUID_DETAILS, b"~Details view"),
            (CTXT_TREE, MENUID_EXPLORER, b"~Explorer view"),
        ] {
            if flags & bit != 0 {
                open.push(Menu::Item(id as u16, text, true));
            }
        }
    }
    if (is(t, "WPProgram") || is(t, "WPProgramFile")) && flags & CTXT_PROGRAM != 0 {
        open.push(Menu::Item(WPMENUID_PROGRAM as u16, b"~Program", true));
    }
    // Objects whose opening acts (rs2obj.rs, minwin.rs).
    let action: Option<&[u8]> = if is(t, "RS2Shutdown") {
        Some(b"~Shut down")
    } else if is(t, "RS2WindowList") {
        Some(b"~Window list")
    } else if is(t, "WPMinWindow") {
        Some(b"~Restore")
    } else if is(t, "Mindex") {
        Some(b"~Index")
    } else if is(t, "WPUrl") {
        Some(b"~Browser")
    } else if is(t, "SmartCenter") {
        Some(b"~WarpCenter")
    } else if is(t, "WPLaunchPad") {
        Some(b"~LaunchPad")
    } else if is(t, "WPClock") {
        Some(b"Date/~Time")
    } else if is(t, "WPPalette") {
        Some(b"~Palette")
    } else {
        None
    };
    if let Some(text) = action {
        open.push(Menu::Item(WPMENUID_PROGRAM as u16, text, true));
    }
    if is(t, "WPPower") {
        open.push(Menu::Item(MENUID_FULLSTATUS as u16, b"~Full status", true));
    }
    // A printer's views list its jobs (a template has none).
    if is(t, "WPPrinter") && obj::call(m::WPObject::wpQueryStyle, &[t]) as u32 & obj::OBJSTYLE_TEMPLATE == 0 {
        open.push(Menu::Item(WPMENUID_ICON as u16, b"~Icon view", true));
        open.push(Menu::Item(WPMENUID_DETAILS as u16, b"~Details view", true));
    }
    if is(t, "WPSpool") {
        for (id, text) in [
            (WPMENUID_ICON, &b"~Icon view"[..]),
            (WPMENUID_DETAILS, b"~Details view"),
            (MENUID_PORTVIEW, b"~Port view"),
            (MENUID_ALLJOBSVIEW, b"~All jobs view"),
        ] {
            open.push(Menu::Item(id as u16, text, true));
        }
    }
    // A multimedia data file's Player (or Viewer) and a sound's Editor.
    for (id, text) in crate::mm::open_items(t) {
        open.push(Menu::Item(id, text, true));
    }
    open.extend(file_items(t));
    let ids: Vec<u16> = open.iter().filter_map(|i| if let Menu::Item(id, _, _) = i { Some(*id) } else { None }).collect();
    let &first = ids.first()?;
    let view = match obj::call(m::WPObject::wpQueryDefaultView, &[t]) as u32 {
        OPEN_TREE => WPMENUID_TREE,
        OPEN_DETAILS => WPMENUID_DETAILS,
        OPEN_EXPLORER => MENUID_EXPLORER,
        OPEN_RUNNING => WPMENUID_PROGRAM,
        _ => WPMENUID_ICON,
    } as u16;
    let default = if ids.contains(&view) { view } else { first };
    Some(Menu::Cond(WPMENUID_OPEN as u16, b"~Open as", default, open))
}

/// The templates a new object like `o` can come from: those of its class.
fn templates_of(o: usize) -> Vec<usize> {
    let mut v = Vec::new();
    let f = wps::object_from_location(b"<WP_TEMPS>");
    if f == 0 || !is(f, "WPFolder") {
        return v;
    }
    let mut t = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[f, 0, 0]);
    while t != 0 && v.len() < 16 {
        if crate::templates::is_template(t) && crate::som::class_of(t) == crate::som::class_of(o) {
            v.push(t);
        }
        t = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[f, t, 1]);
    }
    v
}

/// The titles of templates_of, in the Create another submenu being shown.
static mut TITLES: Vec<Vec<u8>> = Vec::new();

/// Create another: like the object (Default), or from a template of its
/// class.
#[allow(static_mut_refs)]
fn create_another(o: usize) -> Menu<'static> {
    let mut v = alloc::vec![Menu::Item(MENUID_CREATEDEFAULT as u16, &b"D~efault"[..], true)];
    unsafe { TITLES = templates_of(o).into_iter().map(|t| obj::title(t).into_iter().map(|c| if c == b'\n' { b' ' } else { c }).collect()).collect() };
    for (i, t) in unsafe { TITLES.iter() }.enumerate() {
        v.push(Menu::Item((MENUID_CREATEFROM + i as u32) as u16, t.as_slice(), true));
    }
    Menu::Cond(WPMENUID_CREATEANOTHER as u16, b"Create a~nother", MENUID_CREATEDEFAULT as u16, v)
}

/// Create another, Move, Copy, (Paste,) Create shadow and Delete, as far
/// as the object's style and the folder's menu setting allow.
fn object_items(o: usize, flags: u32) -> Vec<Menu<'static>> {
    let mut v = Vec::new();
    if flags & CTXT_NEW != 0 && flags & CTXT_COPY != 0 && !is(o, "WPShadow") && !is(o, "WPDisk") && !is(o, "WPMinWindow") {
        v.push(create_another(o));
    }
    if flags & CTXT_MOVE != 0 {
        v.push(Menu::Item(WPMENUID_MOVE as u16, b"~Move...", true));
    }
    if flags & CTXT_COPY != 0 {
        v.push(Menu::Item(WPMENUID_COPY as u16, b"~Copy...", true));
    }
    // A folder takes what the clipboard holds (clip.rs).
    if (is(o, "WPFolder") || is(o, "WPDisk")) && crate::clip::has_data() {
        v.push(Menu::Item(WPMENUID_PASTE as u16, b"Pas~te...", true));
    }
    if flags & CTXT_SHADOW != 0 {
        v.push(Menu::Item(WPMENUID_CREATESHADOW as u16, b"Create shado~w...", true));
    }
    if flags & CTXT_DELETE != 0 {
        v.push(Menu::Item(WPMENUID_DELETE as u16, b"~Delete...", true));
    }
    v
}

/// The Window submenu of a folder window's menu: its system menu's
/// commands, as far as the window has them.
fn window_menu(frame: u32) -> Menu<'static> {
    const MM_QUERYITEMATTR: u32 = 0x0191;
    const MIA_DISABLED: u32 = 0x4000;
    const WS_MAXIMIZED: u32 = 0x0080_0000;
    const WS_MINIMIZED: u32 = 0x0100_0000;
    let style = unsafe { WinQueryWindowULong(frame, -2) };
    let sys = unsafe { WinWindowFromID(frame, 0x8002) };
    let has = |sc: u32| sys != 0 && send(sys, MM_QUERYITEMATTR, mp(sc, 1), MIA_DISABLED) & MIA_DISABLED == 0;
    let (maxed, minned) = (style & WS_MAXIMIZED != 0, style & WS_MINIMIZED != 0);
    let it = |i: usize, t: &'static [u8], on: bool| Menu::Item((MENUID_WINDOW + i as u32) as u16, t, on);
    Menu::SubId(
        MENUID_WINDOW as u16 - 1,
        b"Wind~ow",
        alloc::vec![
            it(0, b"~Restore\tAlt+F5", maxed || minned),
            it(1, b"~Move\tAlt+F7", !maxed),
            it(2, b"~Size\tAlt+F8", !maxed && !minned && has(WINDOW_COMMANDS[2])),
            it(3, b"Mi~nimize\tAlt+F9", !minned && has(WINDOW_COMMANDS[3])),
            it(4, b"Ma~ximize\tAlt+F10", !maxed && has(WINDOW_COMMANDS[4])),
            it(5, b"~Hide\tAlt+F11", has(WINDOW_COMMANDS[5])),
            Menu::Sep,
            it(6, b"~Close\tAlt+F4", true),
            Menu::Sep,
            it(7, b"Window ~list\tCtrl+Esc", true),
        ],
    )
}

/// The items of an object's pop-up menu, in IBM's groups: the object's
/// own (MENU_OBJECTPOPUP) or its open view's (MENU_OPENVIEWPOPUP).
pub fn popup_items(o: usize, kind: u32) -> Vec<Menu<'static>> {
    let flags = filter_flags(o);
    let t = behind(o);
    let folder = is(t, "WPFolder");
    let views = folder || is(t, "WPDisk");
    let desktop = is(o, "WPDesktop");
    let in_view = kind == MENU_OPENVIEWPOPUP;
    let link = kind == MENU_LINKPOPUP;
    let mut groups: Vec<Vec<Menu>> = Vec::new();

    let mut first = Vec::new();
    if flags & CTXT_OPEN != 0 {
        first.extend(open_menu(o, flags));
    }
    if flags & CTXT_SETTINGS != 0 {
        first.push(Menu::Item(WPMENUID_PROPERTIES as u16, b"Propertie~s", true));
    }
    if in_view && folder && obj::folder_of(o) != 0 {
        first.push(Menu::Item(WPMENUID_OPENPARENT as u16, b"Open ~parent", true));
    }
    if flags & CTXT_HELP != 0 {
        let mut v = help_items();
        if desktop {
            v.push(Menu::Item(WPMENUID_PRODINFO as u16, b"~Product information", true));
        }
        first.push(Menu::Cond(WPMENUID_HELP as u16, b"~Help", WPMENUID_EXTENDEDHELP as u16, v));
    }
    groups.push(first);

    // Short menus (the folder's Menu page): no Copy, Move, Create another
    // or Create shadow.
    let f = obj::folder_of(o);
    let short = f != 0 && crate::usermenu::menu_style(f) == crate::usermenu::MENUS_SHORT;
    let mut of = if short { flags & !(CTXT_COPY | CTXT_MOVE | CTXT_NEW | CTXT_SHADOW) } else { flags };
    if link {
        of &= !(CTXT_DELETE | CTXT_MOVE | CTXT_NEW);
    }
    if in_view && views {
        // Not the object whose window the menu is in.
        of &= !CTXT_DELETE;
    }
    if desktop {
        of &= CTXT_SHADOW;
    }
    let mut own = object_items(o, of);
    // Data files print on the default printer (printer.rs).
    if !in_view && flags & CTXT_PRINT != 0 && is(o, "WPDataFile") && !folder {
        own.push(Menu::Item(WPMENUID_PRINT as u16, b"P~rint", true));
    }
    // rs2's own: Rename, as F2 (IBM's menus have none).
    let style = obj::call(m::WPObject::wpQueryStyle, &[o]) as u32;
    if !in_view && !link && !short && style & obj::OBJSTYLE_NORENAME == 0 && view::find_client(crate::arrange::menu_client()).is_some_and(|w| view::record_of(w, o) != 0) {
        own.push(Menu::Item(MENUID_RENAME as u16, b"R~ename", true));
    }
    groups.push(own);

    // Pickup and Drop (lazy.rs).
    if !desktop || in_view {
        let frame = crate::arrange::menu_frame();
        groups.push(crate::lazy::menu_items(o, !desktop && !link && crate::lazy::view_for(o, frame).is_some(), frame));
    }

    let mut look = Vec::new();
    if views && flags & CTXT_FIND != 0 && !is(t, "WPMinWinViewer") {
        look.push(Menu::Item(WPMENUID_FIND as u16, b"~Find...", true));
    }
    if in_view && views {
        let w = view::find_client(crate::arrange::menu_client());
        let now = w.map_or(0, view::shown_view);
        let mut v = Vec::new();
        if folder {
            for (bit, view, id, text) in [
                (CTXT_ICON, OPEN_CONTENTS, WPMENUID_CHANGETOICON, &b"~Icon view"[..]),
                (CTXT_TREE, OPEN_TREE, WPMENUID_CHANGETOTREE, b"~Tree view"),
                (CTXT_DETAILS, OPEN_DETAILS, WPMENUID_CHANGETODETAILS, b"~Details view"),
                (CTXT_TREE, OPEN_EXPLORER, MENUID_CHANGETOEXPLORER, b"~Explorer view"),
            ] {
                if flags & bit != 0 && now != view {
                    v.push(Menu::Item(id as u16, text, true));
                }
            }
            v.push(Menu::Sep);
        }
        v.push(Menu::Item(WPMENUID_SELALL as u16, b"Select ~all\tCtrl+/", true));
        v.push(Menu::Item(WPMENUID_DESELALL as u16, b"Dese~lect all\tCtrl+\\", true));
        if folder && flags & CTXT_REFRESH != 0 {
            v.push(Menu::Item(WPMENUID_REFRESH as u16, b"~Refresh now", true));
        }
        look.push(Menu::SubId(WPMENUID_VIEW as u16, b"~View", v));
        if folder && flags & CTXT_SORT != 0 {
            look.push(crate::sortinc::menu(o));
        }
        if flags & CTXT_ARRANGE != 0 {
            look.extend(crate::arrange::menu_items(o, crate::arrange::menu_view_is_icon(), false));
        }
    }
    groups.push(look);

    if in_view {
        if desktop {
            let mut v = alloc::vec![
                Menu::Item(WPMENUID_LOCKUP as u16, b"~Lockup now", true),
                Menu::Item(WPMENUID_SHUTDOWN as u16, b"Shut ~down...", true),
            ];
            if wps::object_from_location(b"<WP_CONFIG>") != 0 {
                v.push(Menu::Item(WPMENUID_SYSTEMSETUP as u16, b"S~ystem setup", true));
            }
            // rs2's own (IBM's menu has none).
            v.push(Menu::Item(WPMENUID_WINDOWLIST as u16, b"Wi~ndow list", true));
            groups.push(v);
        }
    } else {
        if t != o || link {
            // A shadow's object.
            let style = obj::call(m::WPObject::wpQueryStyle, &[t]) as u32;
            let mut v = alloc::vec![Menu::Item(MENUID_LOCATE as u16, &b"~Locate"[..], obj::folder_of(t) != 0)];
            if style & OBJSTYLE_NOCOPY == 0 {
                v.push(Menu::Item(MENUID_COPYORIGINAL as u16, b"~Copy...", true));
            }
            if style & OBJSTYLE_NODELETE == 0 {
                v.push(Menu::Item(MENUID_DELETEORIGINAL as u16, b"~Delete...", true));
            }
            groups.push(alloc::vec![Menu::SubId(MENUID_ORIGINAL as u16, b"Ori~ginal", v)]);
        }
        if f != 0 && !link && !is(o, "WPMinWindow") {
            let on = obj::call(m::WPObject::wpQueryStyle, &[o]) as u32 & obj::OBJSTYLE_LOCKEDINPLACE != 0;
            groups.push(alloc::vec![Menu::SubId(
                WPMENUID_LOCKEDINPLACE as u16,
                b"~Lock in Place",
                alloc::vec![Menu::Check(WPMENUID_LOCKEDINPLACEYES as u16, b"~Yes", on), Menu::Check(WPMENUID_LOCKEDINPLACENO as u16, b"~No", !on)],
            )]);
        }
    }
    let mut items = Vec::new();
    for g in groups.into_iter().filter(|g| !g.is_empty()) {
        if !items.is_empty() {
            items.push(Menu::Sep);
        }
        items.extend(g);
    }
    items
}

// ---- Folder menu bars ----
//
// As Warp 4's (IBM's resource 926 in PMWPMRI and ShlDisplayFolderMenu,
// studied with Ghidra): Folder, Edit, View, Selected and Help, whose
// pull-downs (ids 719-723) are filled each time they drop
// (WM_INITMENU): Folder and View act on the folder, Edit and Selected
// on the objects selected in the window, Help on the folder.

pub const WPMENUID_FOLDERPULLDOWN: u32 = 719;
pub const WPMENUID_EDITPULLDOWN: u32 = 720;
pub const WPMENUID_VIEWPULLDOWN: u32 = 721;
pub const WPMENUID_SELECTEDPULLDOWN: u32 = 722;
pub const WPMENUID_HELPPULLDOWN: u32 = 723;
pub const WPMENUID_SELALL: u32 = 114;
pub const WPMENUID_DESELALL: u32 = 115;
pub const WPMENUID_OPENPARENT: u32 = 714;
pub const WPMENUID_PASTE: u32 = 715;
pub const WPMENUID_CHANGETOICON: u32 = 716;
pub const WPMENUID_CHANGETOTREE: u32 = 717;
pub const WPMENUID_CHANGETODETAILS: u32 = 718;

/// The items the Edit pull-down has and the Selected one leaves out.
const EDIT_IDS: [u32; 6] = [WPMENUID_CREATEANOTHER, WPMENUID_MOVE, WPMENUID_COPY, WPMENUID_PASTE, WPMENUID_CREATESHADOW, WPMENUID_DELETE];

/// The menu bar of a folder window (an action bar on the frame).
pub fn menu_bar_template() -> Vec<u8> {
    menu_template(&[
        Menu::SubId(WPMENUID_FOLDERPULLDOWN as u16, b"~Folder", Vec::new()),
        Menu::SubId(WPMENUID_EDITPULLDOWN as u16, b"~Edit", Vec::new()),
        Menu::SubId(WPMENUID_VIEWPULLDOWN as u16, b"~View", Vec::new()),
        Menu::SubId(WPMENUID_SELECTEDPULLDOWN as u16, b"~Selected", Vec::new()),
        Menu::SubId(WPMENUID_HELPPULLDOWN as u16, b"~Help", Vec::new()),
    ])
}

fn help_items() -> Vec<Menu<'static>> {
    alloc::vec![
        Menu::Item(WPMENUID_HELPINDEX as u16, b"Help ~index", true),
        Menu::Item(WPMENUID_EXTENDEDHELP as u16, b"~General help", true),
        Menu::Item(WPMENUID_HELP_FOR_HELP as u16, b"~Using help", true),
        Menu::Item(WPMENUID_HELPKEYS as u16, b"~Keys help", true),
    ]
}

/// The items of a pull-down of a folder window's menu bar: `folder` is
/// the window's folder, `sel` the objects selected in it, `view` its
/// view (OPEN_CONTENTS, OPEN_TREE, OPEN_DETAILS or OPEN_EXPLORER).
pub fn pulldown_items(id: u32, folder: usize, sel: &[usize], view: u32) -> Vec<Menu<'static>> {
    let ff = filter_flags(folder);
    let style = obj::call(m::WPObject::wpQueryStyle, &[folder]) as u32;
    match id {
        WPMENUID_FOLDERPULLDOWN => {
            let mut v = Vec::new();
            if ff & CTXT_OPEN != 0 {
                v.extend(open_menu(folder, ff));
            }
            if ff & CTXT_SETTINGS != 0 {
                v.push(Menu::Item(WPMENUID_PROPERTIES as u16, b"Propertie~s", true));
            }
            v.push(Menu::Item(WPMENUID_OPENPARENT as u16, b"Open ~parent", obj::folder_of(folder) != 0));
            v.push(Menu::Sep);
            if ff & CTXT_NEW != 0 {
                v.push(create_another(folder));
            }
            if ff & CTXT_MOVE != 0 {
                v.push(Menu::Item(WPMENUID_MOVE as u16, b"~Move...", style & obj::OBJSTYLE_NOMOVE == 0));
            }
            if ff & CTXT_COPY != 0 {
                v.push(Menu::Item(WPMENUID_COPY as u16, b"~Copy...", style & obj::OBJSTYLE_NOCOPY == 0));
            }
            if ff & CTXT_SHADOW != 0 {
                v.push(Menu::Item(WPMENUID_CREATESHADOW as u16, b"Create shado~w...", style & obj::OBJSTYLE_NOLINK == 0));
            }
            if ff & CTXT_DELETE != 0 {
                v.push(Menu::Item(WPMENUID_DELETE as u16, b"~Delete...", style & obj::OBJSTYLE_NODELETE == 0));
            }
            // Pickup and Drop of the folder itself (lazy.rs).
            let lazy = crate::lazy::menu_items(folder, true, crate::arrange::menu_frame());
            if !lazy.is_empty() {
                v.push(Menu::Sep);
                v.extend(lazy);
            }
            v
        }
        WPMENUID_EDITPULLDOWN => {
            // What every selected object allows.
            let any = !sel.is_empty();
            let all = |bit: u32, nostyle: u32| {
                any && sel.iter().all(|&o| filter_flags(o) & bit != 0 && obj::call(m::WPObject::wpQueryStyle, &[o]) as u32 & nostyle == 0)
            };
            alloc::vec![
                match sel {
                    [o] if all(CTXT_NEW, obj::OBJSTYLE_NOCOPY) && !is(*o, "WPShadow") => create_another(*o),
                    _ => Menu::Item(WPMENUID_CREATEANOTHER as u16, b"Create a~nother", false),
                },
                Menu::Item(WPMENUID_MOVE as u16, b"~Move...", all(CTXT_MOVE, obj::OBJSTYLE_NOMOVE)),
                Menu::Item(WPMENUID_COPY as u16, b"~Copy...", all(CTXT_COPY, obj::OBJSTYLE_NOCOPY)),
                // Into the folder, whatever the clipboard holds (clip.rs).
                Menu::Item(WPMENUID_PASTE as u16, b"~Paste...", crate::clip::has_data()),
                Menu::Item(WPMENUID_CREATESHADOW as u16, b"Create shado~w...", all(CTXT_SHADOW, obj::OBJSTYLE_NOLINK)),
                Menu::Item(WPMENUID_DELETE as u16, b"~Delete...", all(CTXT_DELETE, obj::OBJSTYLE_NODELETE)),
                Menu::Sep,
                Menu::Item(WPMENUID_SELALL as u16, b"~Select all\tCtrl+/", true),
                Menu::Item(WPMENUID_DESELALL as u16, b"Dese~lect all\tCtrl+\\", any),
                Menu::Sep,
                Menu::Item(WPMENUID_FIND as u16, b"~Find...", ff & CTXT_FIND != 0),
            ]
        }
        WPMENUID_VIEWPULLDOWN => {
            let mut v = alloc::vec![
                Menu::Item(WPMENUID_CHANGETOICON as u16, b"~Icon view", view != OPEN_CONTENTS),
                Menu::Item(WPMENUID_CHANGETOTREE as u16, b"~Tree view", view != OPEN_TREE),
                Menu::Item(WPMENUID_CHANGETODETAILS as u16, b"~Details view", view != OPEN_DETAILS),
                Menu::Item(MENUID_CHANGETOEXPLORER as u16, b"~Explorer view", view != OPEN_EXPLORER),
                Menu::Sep,
            ];
            if ff & CTXT_SORT != 0 {
                v.push(crate::sortinc::menu(folder));
            }
            if ff & CTXT_ARRANGE != 0 {
                v.extend(crate::arrange::menu_items(folder, view == OPEN_CONTENTS, true));
            }
            v.push(Menu::Item(WPMENUID_REFRESH as u16, b"~Refresh now", true));
            v
        }
        WPMENUID_SELECTEDPULLDOWN => {
            // The first selected object's menu without the Edit items
            // (IBM's ShlLoadPulldownMenu takes them out of menu 101).
            let mut v: Vec<Menu> = match sel.first() {
                Some(&o) => popup_items(o, MENU_OBJECTPOPUP),
                None => alloc::vec![
                    Menu::Item(WPMENUID_OPEN as u16, b"~Open as", false),
                    Menu::Item(WPMENUID_PROPERTIES as u16, b"Propertie~s", false),
                    Menu::Item(WPMENUID_HELP as u16, b"~Help", false),
                ],
            };
            v.retain(|it| !matches!(it, Menu::Item(id, _, _) | Menu::Cond(id, _, _, _) if EDIT_IDS.contains(&(*id as u32))));
            // No separators at the ends or twice.
            let mut out: Vec<Menu> = Vec::new();
            for it in v {
                if matches!(it, Menu::Sep) && (out.is_empty() || matches!(out.last(), Some(Menu::Sep))) {
                    continue;
                }
                out.push(it);
            }
            while matches!(out.last(), Some(Menu::Sep)) {
                out.pop();
            }
            out
        }
        _ => help_items(),
    }
}

/// MENUITEM as MM_INSERTITEM takes it.
fn insert_item(menu: u32, style: u16, attr: u16, id: u16, sub: u32, text: &[u8]) {
    let mi = MenuItem { pos: -1, style, attr, id, sub, item: 0 };
    let t = crate::util::z(text);
    send(menu, MM_INSERTITEM, &mi as *const MenuItem as u32, t.as_ptr() as u32);
}

/// Put `items` in an existing menu in place of what it had (a pull-down
/// filled as it drops).
pub fn fill_menu(menu: u32, items: &[Menu]) {
    const MM_DELETEITEM: u32 = 0x0181;
    while send(menu, MM_QUERYITEMCOUNT, 0, 0) > 0 {
        let id = send(menu, MM_ITEMIDFROMPOSITION, 0, 0) & 0xffff;
        let before = send(menu, MM_QUERYITEMCOUNT, 0, 0);
        send(menu, MM_DELETEITEM, mp(id, 0), 0);
        if send(menu, MM_QUERYITEMCOUNT, 0, 0) >= before {
            break;
        }
    }
    append(menu, items);
}

/// Put `items` at the end of a menu.
pub fn append(menu: u32, items: &[Menu]) {
    for it in items {
        match it {
            Menu::Item(id, t, on) => insert_item(menu, MIS_TEXT, if *on { 0 } else { MIA_DISABLED }, *id, 0, t),
            Menu::Check(id, t, on) => insert_item(menu, MIS_TEXT, if *on { MIA_CHECKED } else { 0 }, *id, 0, t),
            Menu::Sep => insert_item(menu, MIS_SEPARATOR, 0, 0xffff, 0, b""),
            Menu::Sub(t, s) => insert_item(menu, MIS_TEXT | MIS_SUBMENU, 0, 0xfff0, popup_menu(s), t),
            Menu::SubId(id, t, s) | Menu::Cond(id, t, _, s) => insert_item(menu, MIS_TEXT | MIS_SUBMENU, 0, *id, popup_menu(s), t),
        }
    }
    set_defaults(menu, items);
}

/// The selected objects of the view the menu came from (or the object
/// alone).
fn selection(o: usize, frame: u32) -> Vec<usize> {
    view::by_frame(frame).map_or(alloc::vec![o], |w| view::selected(w, o))
}

fn view_of(o: usize, view: u32) {
    obj::call(m::WPObject::wpViewObject, &[o, 0, view as usize, 0]);
}

extern "C" fn wpMenuItemSelected(o: usize, frame: u32, id: u32) -> u32 {
    match id {
        0 | WPMENUID_OPEN => view_of(o, OPEN_DEFAULT),
        WPMENUID_PROPERTIES => view_of(o, OPEN_SETTINGS),
        WPMENUID_ICON => view_of(o, OPEN_CONTENTS),
        WPMENUID_TREE => view_of(o, OPEN_TREE),
        WPMENUID_DETAILS => view_of(o, OPEN_DETAILS),
        MENUID_EXPLORER => view_of(o, OPEN_EXPLORER),
        WPMENUID_PROGRAM => view_of(o, OPEN_RUNNING),
        MENUID_MOUNT => crate::iso::open(&wps::path_of(behind(o)).unwrap_or_default()),
        MENUID_OPENEDITOR => crate::fs::open_in_editor(behind(o)),
        _ if (MENUID_OPENWITH..MENUID_OPENEDITOR).contains(&id) => {
            let t = behind(o);
            if let Some(&prog) = crate::fs::programs_for(t).get((id - MENUID_OPENWITH) as usize) {
                crate::fs::open_with(t, prog);
            }
        }
        WPMENUID_REFRESH => view::refresh(o),
        WPMENUID_PRINT => {
            crate::printer::print_object(o);
        }
        WPMENUID_HELP | WPMENUID_EXTENDEDHELP => crate::help::show(o),
        WPMENUID_HELPINDEX => {
            crate::help::request(frame, crate::help::LIBRARY, crate::help::HM_HELP_INDEX, 0, 0);
        }
        WPMENUID_HELP_FOR_HELP => {
            crate::help::request(frame, crate::help::LIBRARY, crate::help::HM_DISPLAY_HELP, 0, 0);
        }
        WPMENUID_HELPKEYS => {
            obj::call(m::WPObject::wpDisplayHelp, &[o, crate::help::PANEL_KEYS as usize, crate::help::LIBRARY.as_ptr() as usize]);
        }
        WPMENUID_SHUTDOWN => crate::shutdown::ask(),
        WPMENUID_WINDOWLIST => {
            post(HWND_DESKTOP, WM_RS2_WINLIST, 0, 0);
        }
        MENUID_RENAME => {
            if let Some(w) = view::by_frame(frame) {
                view::rename(w, o);
            }
        }
        WPMENUID_LOCKUP => {
            crate::desktop::lock_now();
        }
        WPMENUID_SYSTEMSETUP => {
            let c = wps::object_from_location(b"<WP_CONFIG>");
            if c != 0 {
                view_of(c, OPEN_DEFAULT);
            }
        }
        WPMENUID_PRODINFO => {
            // MB_OK | MB_INFORMATION | MB_MOVEABLE
            message(0, b"rs2\nDesktop Folder\n\nAn OS/2 Warp 4 compatible system written in Rust.", b"Desktop - Product Information", 0x4030);
        }
        WPMENUID_CLOSE if frame != 0 => {
            post(frame, WM_SYSCOMMAND, SC_CLOSE, 0);
        }
        _ if (MENUID_WINDOW..MENUID_WINDOW + WINDOW_COMMANDS.len() as u32).contains(&id) => {
            let sc = WINDOW_COMMANDS[(id - MENUID_WINDOW) as usize];
            if sc == 0x8011 {
                post(HWND_DESKTOP, WM_RS2_WINLIST, 0, 0);
            } else if frame != 0 {
                post(frame, WM_SYSCOMMAND, sc, 0);
            }
        }
        WPMENUID_LOCKEDINPLACEYES | WPMENUID_LOCKEDINPLACENO => {
            for x in selection(o, frame) {
                let s = obj::call(m::WPObject::wpQueryStyle, &[x]) as u32;
                let s = if id == WPMENUID_LOCKEDINPLACEYES { s | obj::OBJSTYLE_LOCKEDINPLACE } else { s & !obj::OBJSTYLE_LOCKEDINPLACE };
                obj::call(m::WPObject::wpSetStyle, &[x, s as usize]);
                obj::call(m::WPObject::wpSaveDeferred, &[x]);
            }
        }
        MENUID_LOCATE => view::locate(behind(o)),
        MENUID_COPYORIGINAL => {
            obj::call(m::WPObject::wpMenuItemSelected, &[behind(o), 0, WPMENUID_COPY as usize]);
        }
        MENUID_DELETEORIGINAL => crate::delete::delete_objects(frame, &[behind(o)]),
        WPMENUID_PASTE => {
            // A drive pastes into its root folder.
            let f = if is(o, "WPDisk") { crate::abs::root_of(o) } else { o };
            crate::clip::paste(f);
        }
        WPMENUID_FIND => {
            // A drive searches its root folder.
            let o = behind(o);
            let f = if is(o, "WPDisk") { crate::abs::root_of(o) } else { o };
            if f != 0 {
                crate::find::ask(f);
            }
        }
        _ if id == WPMENUID_CREATEANOTHER || (MENUID_CREATEDEFAULT..MENUID_CREATEFROM + 16).contains(&id) => {
            let from = if id < MENUID_CREATEFROM { o } else { templates_of(o).get((id - MENUID_CREATEFROM) as usize).copied().unwrap_or(o) };
            let start = wps::path_of(obj::folder_of(o)).map(|mut p| {
                if !p.ends_with(b"\\") {
                    p.push(b'\\');
                }
                p
            });
            let t = obj::title(from);
            if let Some((f, n)) = crate::filejob::pick_folder(b"Create Another", b"C~reate", Some(&t), start.as_deref()) {
                crate::templates::create_from(from, f, Some(&n));
            }
        }
        WPMENUID_COPY | WPMENUID_MOVE | WPMENUID_CREATESHADOW => {
            let objs = selection(o, frame);
            let start = wps::path_of(obj::folder_of(o)).map(|mut p| {
                if !p.ends_with(b"\\") {
                    p.push(b'\\');
                }
                p
            });
            let (title, button): (&[u8], &[u8]) = match id {
                WPMENUID_COPY => (b"Copy", b"~Copy"),
                WPMENUID_MOVE => (b"Move", b"~Move"),
                _ => (b"Create Shadow", b"C~reate"),
            };
            // One object copied can get a new name on the way.
            let name = (id == WPMENUID_COPY && objs.len() == 1).then(|| wps::path_of(o).map(|p| crate::fileops::name_of(&p).to_vec()).unwrap_or_else(|| obj::title(o)));
            if let Some((f, n)) = crate::filejob::pick_folder(title, button, name.as_deref(), start.as_deref()) {
                match id {
                    WPMENUID_COPY => crate::filejob::transfer(crate::filejob::Op::Copy, &objs, f, Some(&n)),
                    WPMENUID_MOVE => crate::filejob::transfer(crate::filejob::Op::Move, &objs, f, None),
                    _ => {
                        for &x in &objs {
                            obj::call(m::WPObject::wpCreateShadowObject, &[x, f, 0]);
                        }
                    }
                }
            }
        }
        WPMENUID_DELETE => {
            let objs = selection(o, frame);
            crate::delete::delete_objects(frame, &objs);
        }
        _ if crate::arrange::selected(o, frame, id) => {}
        _ if crate::lazy::selected(o, frame, id) => {}
        _ if crate::sortinc::is_menu_item(id) => {
            crate::arrange::before_sort(o);
            crate::sortinc::menu_selected(o, id);
        }
        _ if crate::usermenu::selected(o, id) => {}
        // A shadow's menu has the items of its object's class.
        _ if behind(o) != o => return obj::call(m::WPObject::wpMenuItemSelected, &[behind(o), frame as usize, id as usize]) as u32,
        _ => return 0,
    }
    1
}

extern "C" fn wpMenuItemHelpSelected(_o: usize, _main: u32, _sub: u32) -> u32 {
    0
}

methods! {
    __m_wpFilterPopupMenu => wpFilterPopupMenu, 4;
    __m_wpModifyPopupMenu => wpModifyPopupMenu, 4;
    __m_wpInsertPopupMenuItems => wpInsertPopupMenuItems, 6;
    __m_wpDisplayMenu => wpDisplayMenu, 6;
    __m_wpMenuItemSelected => wpMenuItemSelected, 3;
    __m_wpMenuItemHelpSelected => wpMenuItemHelpSelected, 3;
}

pub fn methods() -> Vec<(&'static str, usize)> {
    alloc::vec![
        ("wpFilterPopupMenu", __m_wpFilterPopupMenu as usize),
        ("wpModifyPopupMenu", __m_wpModifyPopupMenu as usize),
        ("wpInsertPopupMenuItems", __m_wpInsertPopupMenuItems as usize),
        ("wpDisplayMenu", __m_wpDisplayMenu as usize),
        ("wpMenuItemSelected", __m_wpMenuItemSelected as usize),
        ("wpMenuItemHelpSelected", __m_wpMenuItemHelpSelected as usize),
    ]
}

pub fn _unused(_: Impl) {}
