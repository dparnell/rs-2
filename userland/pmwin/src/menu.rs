//! Menus (WC_MENU): menu bars, title-bar buttons (system menu, min/max)
//! and pull-down/pop-up menus, built from menu templates or MM_*
//! messages.
//!
//! Each submenu is its own hidden menu window, a child of the desktop,
//! shown below or beside its item while the menu is in use. Menu mode
//! (tracking) is driven by the menu messages: the root menu holds the
//! mouse capture and gets the queue's keys (the focus window keeps the
//! focus, as in PM), sends WM_INITMENU and WM_MENUSELECT to its
//! owner and posts WM_COMMAND (WM_SYSCOMMAND for MIS_SYSCOMMAND items,
//! WM_HELP for MIS_HELP) when an item is chosen.

#![allow(non_snake_case)]

use alloc::vec::Vec;

use gpi::{Point, Rect};
use pmwin::{ws, HWND_DESKTOP};

use crate::ctl::{self, *};
use crate::draw::{self, Canvas};
use crate::frame::{self, *};
use crate::lock::wndproc;
use crate::msg::{post, send, WinDefWindowProc};
use crate::res::{self, MenuItemT};
use crate::state::st;
use crate::win::{self, WM_BUTTON1DOWN, WM_BUTTON1UP, WM_CHAR, WM_MOUSEMOVE, WM_PAINT, WM_SYSCOMMAND};

const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;

pub const MS_ACTIONBAR: u32 = 0x0001;
pub const MS_TITLEBUTTON: u32 = 0x0002;
pub const MS_CONDITIONALCASCADE: u32 = 0x0040;

const MIS_TEXT: u16 = 0x0001;
const MIS_BITMAP: u16 = 0x0002;
const MIS_SEPARATOR: u16 = 0x0004;
const MIS_OWNERDRAW: u16 = 0x0008;
const MIS_SUBMENU: u16 = 0x0010;
const MIS_SYSCOMMAND: u16 = 0x0040;
const MIS_HELP: u16 = 0x0080;
const MIS_STATIC: u16 = 0x0100;
/// rs2's own: an item with a small icon before its text (hItem is its
/// pointer handle, 0 for none), as the WarpCenter's folder menus have
/// (pmwp/warpcenter.rs). A menu with one sets all its texts further in.
const MIS_RS2ICON: u16 = 0x4000;
const MIA_CHECKED: u16 = 0x2000;
const MIA_DISABLED: u16 = 0x4000;
const MIA_HILITED: u16 = 0x8000;

const MM_INSERTITEM: u32 = 0x0180;
const MM_DELETEITEM: u32 = 0x0181;
const MM_QUERYITEM: u32 = 0x0182;
const MM_SETITEM: u32 = 0x0183;
const MM_QUERYITEMCOUNT: u32 = 0x0184;
const MM_STARTMENUMODE: u32 = 0x0185;
const MM_ENDMENUMODE: u32 = 0x0186;
const MM_REMOVEITEM: u32 = 0x0188;
const MM_SELECTITEM: u32 = 0x0189;
const MM_QUERYSELITEMID: u32 = 0x018a;
const MM_QUERYITEMTEXT: u32 = 0x018b;
const MM_QUERYITEMTEXTLENGTH: u32 = 0x018c;
const MM_SETITEMHANDLE: u32 = 0x018d;
const MM_SETITEMTEXT: u32 = 0x018e;
const MM_ITEMPOSITIONFROMID: u32 = 0x018f;
const MM_ITEMIDFROMPOSITION: u32 = 0x0190;
const MM_QUERYITEMATTR: u32 = 0x0191;
const MM_SETITEMATTR: u32 = 0x0192;
const MM_ISITEMVALID: u32 = 0x0193;
const MM_QUERYITEMRECT: u32 = 0x0194;
const MM_QUERYDEFAULTITEMID: u32 = 0x0431;
const MM_SETDEFAULTITEMID: u32 = 0x0432;

const MIT_END: i16 = -1;
const MIT_NONE: u32 = 0xffff;

fn item_h() -> i32 {
    crate::scale::px(20)
}
/// Where a vertical menu's texts start.
fn text_x(m: &Menu) -> i32 {
    crate::scale::px(if m.items.iter().any(|it| it.style & MIS_RS2ICON != 0) { 26 } else { 20 })
}
fn sep_h() -> i32 {
    crate::scale::px(8)
}

wndproc! {
    menu_entry => menu_proc;
}

pub struct Item {
    pub style: u16,
    pub attr: u16,
    pub id: u16,
    pub text: Vec<u8>,
    pub sub: u32,
    pub handle: u32,
    /// MIS_OWNERDRAW: the size the owner gave (WM_MEASUREITEM).
    pub size: Option<(i32, i32)>,
}

#[derive(Default)]
pub struct Menu {
    pub items: Vec<Item>,
    /// Highlighted item.
    pub sel: Option<usize>,
    /// Submenu shown for the highlighted item.
    pub open: u32,
    pub default_id: u32,
}

/// Menu tracking: the root menu.
pub struct Mode {
    pub root: u32,
}

/// MENUITEM: iPosition, afStyle, afAttribute, id, hwndSubMenu, hItem.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct MenuItem {
    pos: i16,
    style: u16,
    attr: u16,
    id: u16,
    sub: u32,
    handle: u32,
}

fn data(h: u32) -> Option<&'static mut Menu> {
    ctl::data::<Menu>(h)
}

pub fn is_menu(h: u32) -> bool {
    data(h).is_some()
}

fn kind(h: u32) -> u32 {
    ctl::style(h) & (MS_ACTIONBAR | MS_TITLEBUTTON)
}

fn horizontal(h: u32) -> bool {
    kind(h) != 0
}

pub fn item_count(h: u32) -> i32 {
    data(h).map_or(0, |m| m.items.len() as i32)
}

// ---- Creation ----

/// Create a menu window with items from a template; submenus become
/// hidden menu windows owned by it.
fn create(parent: u32, owner: u32, style: u32, id: u32, items: &[MenuItemT]) -> u32 {
    let h = win::create(parent, b"#4", b"", style, Rect::default(), owner, id, 0);
    if h != 0 {
        fill(h, items);
    }
    h
}

fn fill(h: u32, items: &[MenuItemT]) {
    let mut v = Vec::new();
    for it in items {
        let sub = match &it.sub {
            Some(s) => create(HWND_DESKTOP, h, 0, it.id as u32, s),
            None => 0,
        };
        v.push(Item { style: it.style, attr: it.attr, id: it.id, text: it.text.clone(), sub, handle: 0, size: None });
    }
    if let Some(m) = data(h) {
        m.items = v;
    }
}

fn text_item(style: u16, attr: u16, id: u32, text: &[u8]) -> MenuItemT {
    MenuItemT { style: MIS_TEXT | style, attr, id: id as u16, text: text.to_vec(), sub: None }
}

/// The system menu of a frame (FID_SYSMENU): one button whose submenu
/// has the window commands.
pub fn create_sysmenu(frame: u32, fcf: u32) {
    let dis = |on: bool| if on { 0 } else { MIA_DISABLED };
    let sep = || MenuItemT { style: MIS_SEPARATOR | MIS_SYSCOMMAND, attr: 0, id: 0xffff, text: Vec::new(), sub: None };
    let sc = MIS_SYSCOMMAND;
    let items = alloc::vec![
        text_item(sc, MIA_DISABLED, SC_RESTORE, b"~Restore\tAlt+F5"),
        text_item(sc, 0, SC_MOVE, b"~Move\tAlt+F7"),
        text_item(sc, dis(fcf & FCF_SIZEBORDER != 0), SC_SIZE, b"~Size\tAlt+F8"),
        text_item(sc, dis(fcf & FCF_MINBUTTON != 0), SC_MINIMIZE, b"Mi~nimize\tAlt+F9"),
        text_item(sc, dis(fcf & FCF_MAXBUTTON != 0), SC_MAXIMIZE, b"Ma~ximize\tAlt+F10"),
        text_item(sc, dis(fcf & FCF_HIDEBUTTON != 0), SC_HIDE, b"~Hide\tAlt+F11"),
        sep(),
        text_item(sc, 0, SC_CLOSE, b"~Close\tAlt+F4"),
        sep(),
        text_item(sc, 0, SC_TASKMANAGER, b"Window ~list\tCtrl+Esc"),
    ];
    let root = MenuItemT { style: MIS_BITMAP | MIS_SUBMENU | MIS_SYSCOMMAND, attr: 0, id: SC_SYSMENU as u16, text: Vec::new(), sub: Some(items) };
    create(frame, frame, ws::VISIBLE | MS_TITLEBUTTON, FID_SYSMENU, &[root]);
}

/// The min/max buttons of a frame (FID_MINMAX).
pub fn create_minmax(frame: u32, fcf: u32) {
    let mut items = Vec::new();
    for (flag, id) in [(FCF_HIDEBUTTON, SC_HIDE), (FCF_MINBUTTON, SC_MINIMIZE), (FCF_MAXBUTTON, SC_MAXIMIZE)] {
        if fcf & flag != 0 {
            items.push(MenuItemT { style: MIS_BITMAP | MIS_SYSCOMMAND, attr: 0, id: id as u16, text: Vec::new(), sub: None });
        }
    }
    create(frame, frame, ws::VISIBLE | MS_TITLEBUTTON, FID_MINMAX, &items);
}

/// WinLoadMenu(hwndFrame, hmod, idMenu): a menu bar when the parent is a
/// frame, otherwise a hidden pop-up menu.
#[unsafe(no_mangle)]
pub extern "C" fn WinLoadMenu(parent: u32, hmod: u32, id: u32) -> u32 {
    let Some(items) = res::load(hmod, res::RT_MENU, id).and_then(res::parse_menu) else { return 0 };
    // As IBM's (WinCreateWindow of WC_MENU with MS_ACTIONBAR, whatever
    // the parent): an action bar, as WinCreateMenu's; one that becomes a
    // submenu or pops up turns vertical then. UltiMail's tool bar
    // (UCMenus, UCMENUS.DLL) loads its menu for HWND_OBJECT and sizes it
    // from MM_QUERYITEMRECT: laid out as a vertical menu of no width its
    // items came out of negative width and the bar stayed empty.
    let bar = frame::is_frame(parent);
    let style = if bar { ws::VISIBLE | MS_ACTIONBAR } else { MS_ACTIONBAR };
    let p = if parent == pmwin::HWND_OBJECT || parent == 0 { HWND_DESKTOP } else { parent };
    // The menu's ID is FID_MENU, whatever the resource's (as IBM's
    // PMWIN): a frame finds it so on WM_UPDATEFRAME.
    let h = create(p, parent, style, FID_MENU, &items);
    if bar {
        frame::layout(parent);
    }
    h
}

/// WinCreateMenu(hwndParent, pmt): a menu from a template in memory; an
/// empty one without a template (as IBM's: the Open Watcom GUI library
/// builds its menus so, with MM_INSERTITEM).
#[unsafe(no_mangle)]
pub extern "C" fn WinCreateMenu(parent: u32, pmt: *const u8) -> u32 {
    // No template: an empty menu (IBM's makes the WC_MENU window with the
    // template as its control data; VisualAge Smalltalk fills its menus
    // with MM_INSERTITEM).
    let items = if pmt.is_null() {
        Vec::new()
    } else {
        let cb = unsafe { (pmt as *const u16).read_unaligned() } as usize;
        res::parse_menu(unsafe { core::slice::from_raw_parts(pmt, cb) }).unwrap_or_default()
    };
    // As IBM's WIN32CREATEMENU: always an action bar (style
    // MS_ACTIONBAR), id FID_MENU, owned by the parent. One that becomes a
    // submenu (MM_INSERTITEM) or pops up (WinPopupMenu) turns vertical
    // then. EPM's tool bar (UCMenus, ETKUCMS.DLL) is such a menu inside a
    // window of its own and sizes itself from MM_QUERYITEMRECT.
    let bar = frame::is_frame(parent);
    let p = if parent == pmwin::HWND_OBJECT || parent == 0 { HWND_DESKTOP } else { parent };
    create(p, parent, if bar { ws::VISIBLE | MS_ACTIONBAR } else { MS_ACTIONBAR }, FID_MENU, &items)
}

/// WinPopupMenu(hwndParent, hwndOwner, hwndMenu, x, y, idItem, fs): show
/// a pop-up menu at (x, y) of the parent and track it.
#[unsafe(no_mangle)]
pub extern "C" fn WinPopupMenu(parent: u32, owner: u32, menu: u32, x: i32, y: i32, id: u32, fs: u32) -> u32 {
    const PU_SELECTITEM: u32 = 0x0020;
    if !is_menu(menu) {
        return 0;
    }
    end(None, false);
    let o = st().desk.origin(if parent == 0 { HWND_DESKTOP } else { parent });
    // A menu loaded for a frame (WinLoadMenu with a dialog as the
    // parent) became an action bar there: as a pop-up it is a vertical
    // menu on the desktop.
    if horizontal(menu) || ctl::parent(menu) != HWND_DESKTOP {
        if let Some(w) = st().desk.get_mut(menu) {
            w.style &= !(MS_ACTIONBAR | MS_TITLEBUTTON | ws::VISIBLE);
        }
        st().desk.set_parent(menu, HWND_DESKTOP);
    }
    if let Some(w) = st().desk.get_mut(menu) {
        w.owner = owner;
    }
    adopt(menu, owner);
    let (cw, chh) = popup_size(menu);
    let (sw, sh) = (st().surface.width, st().surface.height);
    let left = (o.x + x).clamp(0, (sw - cw).max(0));
    let bottom = (o.y + y - chh).clamp(0, (sh - chh).max(0));
    st().desk.set_pos(menu, left, bottom, cw, chh);
    st().desk.to_top(menu);
    win::show(menu, true);
    let sel = if fs & PU_SELECTITEM != 0 { find(menu, id as u16, false).map(|(_, i)| i) } else { None };
    start(menu, sel, false);
    1
}

/// A menu made by a thread without a message queue (Windows' menus
/// belong to no thread: a program's first call can be CreateMenu) has
/// none, and nobody would paint it. Where it is put to use it gets the
/// queue of the window it is for.
pub fn adopt(menu: u32, window: u32) {
    let s = st();
    let q = match s.queue_of(window) {
        0 => s.my_queue(),
        q => q,
    };
    if let Some(w) = s.desk.get_mut(menu).filter(|w| w.queue == 0) {
        w.queue = q;
    }
}

// ---- Layout ----

fn label(t: &[u8]) -> (&[u8], &[u8]) {
    match t.iter().position(|&c| c == b'\t') {
        Some(i) => (&t[..i], &t[i + 1..]),
        None => (t, &[]),
    }
}

/// Size of a pop-up menu window for its items.
fn popup_size(h: u32) -> (i32, i32) {
    measure(h);
    let Some(m) = data(h) else { return (0, 0) };
    let px = crate::scale::px;
    let (mut wl, mut wr, mut hh, mut wo) = (0, 0, 6, 0);
    for it in &m.items {
        if it.style & MIS_SEPARATOR != 0 {
            hh += sep_h();
            continue;
        }
        if let Some((w, ih)) = it.size.filter(|_| it.style & MIS_OWNERDRAW != 0) {
            wo = wo.max(w);
            hh += ih;
            continue;
        }
        let (l, r) = label(&it.text);
        wl = wl.max(draw::font_of(h).text_width(&draw::strip_mnemonic(l).0));
        wr = wr.max(draw::font_of(h).text_width(r));
        hh += item_h();
    }
    let text_w = if wl > 0 || wr > 0 { 6 + text_x(m) + px(2) + wl + if wr > 0 { px(24) + wr } else { 0 } + px(22) } else { 0 };
    // As IBM's MenuFormatMenu: an owner-drawn item is as wide as the
    // owner measured it plus the check mark's column (SBMP_MENUCHECK's
    // width), and the menu's right-hand column is at least as wide as
    // the submenu arrow (SBMP_MENUATTACHED's). UltiMail's Windows menu
    // draws its window titles to the edge it is given and lost their
    // ends.
    let owner_w = if wo > 0 { wo + 2 * px(12) } else { 0 };
    (text_w.max(owner_w + 6), hh)
}

/// Where a menu's owner-draw notifications go: the first owner up the
/// chain of menus that is not a menu (IBM's menus pass them up).
fn draw_target(h: u32) -> u32 {
    let mut o = ctl::owner(h);
    for _ in 0..16 {
        if !is_menu(o) {
            break;
        }
        o = ctl::owner(o);
    }
    o
}

/// MIS_OWNERDRAW items not measured yet: WM_MEASUREITEM to the owner
/// (mp1 the menu's id, mp2 an OWNERITEM: fsState/fsStateOld the item's
/// style, fsAttribute/fsAttributeOld its attributes, idItem, hItem; the
/// owner sets rclItem's xRight and yTop to the item's width and
/// height), as IBM's MenuCalcMenuItemSize does. Only on the menu's own
/// thread (never the input thread).
fn measure(h: u32) {
    let Some(m) = data(h) else { return };
    let todo: Vec<(usize, u16, u16, u16, u32)> =
        m.items.iter().enumerate().filter(|(_, it)| it.style & MIS_OWNERDRAW != 0 && it.size.is_none()).map(|(i, it)| (i, it.style, it.attr, it.id, it.handle)).collect();
    if todo.is_empty() || st().queue_of(h) != st().my_queue() {
        return;
    }
    let target = draw_target(h);
    let hps = win::WinGetPS(h);
    for (i, style, attr, id, handle) in todo {
        let mut oi = ctl::OwnerItem {
            hwnd: h,
            hps,
            fs_state: style as u32,
            fs_attribute: attr as u32,
            fs_state_old: style as u32,
            fs_attribute_old: attr as u32,
            id_item: id as i32,
            h_item: handle,
            ..Default::default()
        };
        send(target, ctl::WM_MEASUREITEM, ctl::id(h), &mut oi as *mut ctl::OwnerItem as u32);
        let size = ((oi.rcl.right - oi.rcl.left).max(1), (oi.rcl.top - oi.rcl.bottom).max(1));
        if let Some(it) = data(h).and_then(|m| m.items.get_mut(i)) {
            it.size = Some(size);
        }
    }
    win::WinReleasePS(hps);
}

/// Item rectangles in window coordinates.
fn rects(h: u32) -> Vec<Rect> {
    let Some(m) = data(h) else { return Vec::new() };
    let (cx, cy) = ctl::size(h);
    let mut v = Vec::with_capacity(m.items.len());
    match kind(h) {
        MS_TITLEBUTTON => {
            for i in 0..m.items.len() as i32 {
                v.push(Rect::new(i * cy, 0, (i + 1) * cy, cy));
            }
        }
        MS_ACTIONBAR => {
            let mut x = 2;
            for it in &m.items {
                let w = if it.style & MIS_SEPARATOR != 0 {
                    crate::scale::px(8)
                } else if let Some((w, _)) = it.size.filter(|_| it.style & MIS_OWNERDRAW != 0) {
                    w
                } else {
                    draw::font_of(h).text_width(&draw::strip_mnemonic(&it.text).0) + crate::scale::px(16)
                };
                v.push(Rect::new(x, 0, x + w, cy));
                x += w;
            }
        }
        _ => {
            let mut top = cy - 3;
            for it in &m.items {
                let ih = if it.style & MIS_SEPARATOR != 0 {
                    sep_h()
                } else if let Some((_, ih)) = it.size.filter(|_| it.style & MIS_OWNERDRAW != 0) {
                    ih
                } else {
                    item_h()
                };
                v.push(Rect::new(3, top - ih, cx - 3, top));
                top -= ih;
            }
        }
    }
    v
}

/// The item at a window point.
fn item_at(h: u32, p: Point) -> Option<usize> {
    rects(h).iter().position(|r| r.contains(p))
}

/// The id of the item at `p` (window coordinates) of a menu.
pub fn item_id_at(h: u32, p: Point) -> Option<u32> {
    let i = item_at(h, p)?;
    data(h)?.items.get(i).map(|it| it.id as u32)
}

fn selectable(it: &Item) -> bool {
    it.style & (MIS_SEPARATOR | MIS_STATIC) == 0
}

// ---- Painting ----

/// Paint a menu. MIS_OWNERDRAW items are the owner's (IBM's
/// MenuDrawMiOwner): WM_DRAWITEM with an OWNERITEM (fsState and
/// fsStateOld the item's style, fsAttribute and fsAttributeOld its
/// attributes, MIA_HILITED while it is highlighted) and a presentation
/// space in RGB mode; an item the owner leaves MIA_HILITED in is
/// inverted.
fn paint(h: u32) {
    let k = kind(h);
    measure(h);
    let rs = rects(h);
    let tracking = crate::state::menu_mode().is_some();
    let Some(m) = data(h) else { return };
    let sel = if tracking { m.sel } else { None };
    let items: Vec<(u16, u16, u16, Vec<u8>, bool, u32)> = m.items.iter().map(|i| (i.style, i.attr, i.id, i.text.clone(), i.sub != 0, i.handle)).collect();
    let cond: Vec<bool> = m.items.iter().map(|i| conditional(i.sub).is_some()).collect();
    let default = conditional(h);
    let maximized = ctl::style(ctl::parent(h)) & ws::MAXIMIZED != 0;
    let icon = if k == MS_TITLEBUTTON { frame::icon(ctl::parent(h)) } else { 0 };
    let tx = text_x(m);
    let hps = win::WinBeginPaint(h, 0, core::ptr::null_mut());
    let mut owner: Vec<(Rect, u16, u16, u16, u32)> = Vec::new();
    let col = MenuColors::of(h);
    draw::with(h, hps, |c| {
        let full = c.rect();
        c.fill(full, col.bg);
        if k == 0 {
            c.frame(full, draw::DARK);
            c.raised(Rect::new(1, 1, full.right - 1, full.top - 1));
        }
        for (i, ((style, attr, id, text, has_sub, handle), r)) in items.iter().zip(rs.iter()).enumerate() {
            let hilite = sel == Some(i) || attr & MIA_HILITED != 0;
            match k {
                MS_TITLEBUTTON => title_button(c, *r, *id as u32, hilite, maximized, icon),
                _ if style & MIS_SEPARATOR != 0 => {
                    if k == 0 {
                        let y = r.bottom + r.height() / 2;
                        c.hline(r.left + 2, r.right - 2, y, draw::shadow());
                        c.hline(r.left + 2, r.right - 2, y - 1, draw::light());
                    }
                }
                _ if style & MIS_OWNERDRAW != 0 => {
                    owner.push((*r, *style, if hilite { attr | MIA_HILITED } else { *attr }, *id, *handle));
                }
                _ => {
                    item(c, *r, k, *attr, text, *has_sub, hilite, &col, tx);
                    if style & MIS_RS2ICON != 0 && *handle != 0 {
                        let left = r.left + crate::scale::px(4);
                        let at = Rect::new(left, r.bottom, left + crate::pointer::mini_size(), r.top);
                        crate::pointer::draw_in(c, at, *handle, true, attr & MIA_DISABLED != 0);
                    }
                    if k == 0 && cond[i] {
                        // The arrow on a button of its own.
                        let b = arrow_button(*r);
                        c.fill(b, col.bg);
                        c.raised(b);
                        arrow(c, *r, if attr & MIA_DISABLED != 0 { col.disabled } else { col.fg });
                    }
                    if default == Some(i) && attr & MIA_CHECKED == 0 {
                        // The default item: a diamond.
                        let n = crate::scale::px(3);
                        let (x, y) = (r.left + crate::scale::px(10), r.bottom + r.height() / 2);
                        let fg = if hilite { col.hilite_fg } else { col.fg };
                        for d in -n..=n {
                            let w = n - d.abs();
                            c.fill(Rect::new(x - w, y + d, x + w + 1, y + d + 1), fg);
                        }
                    }
                }
            }
        }
    });
    if !owner.is_empty() {
        let target = draw_target(h);
        for (r, style, attr, id, handle) in owner {
            let mut oi = ctl::OwnerItem {
                hwnd: h,
                hps,
                fs_state: style as u32,
                fs_attribute: attr as u32,
                fs_state_old: style as u32,
                fs_attribute_old: attr as u32,
                rcl: crate::gpiapi::RectL { left: r.left, bottom: r.bottom, right: r.right, top: r.top },
                id_item: id as i32,
                h_item: handle,
            };
            ctl::draw_item_to(target, h, &mut oi, None, col.fg, col.bg);
            if (oi.fs_attribute | oi.fs_attribute_old) & MIA_HILITED as u32 != 0 {
                draw::with(h, hps, |c| c.invert(r));
            }
        }
    }
    win::WinEndPaint(hps);
}

/// A menu's colours: the PP_MENU* presentation parameters (IBM's
/// MenuQueryPresParams), or the system's.
struct MenuColors {
    bg: u32,
    fg: u32,
    disabled: u32,
    hilite_bg: u32,
    hilite_fg: u32,
}

impl MenuColors {
    fn of(h: u32) -> MenuColors {
        use crate::pp::{self, *};
        MenuColors {
            bg: pp::or(h, PP_MENUBACKGROUNDCOLOR, draw::face()),
            fg: pp::or(h, PP_MENUFOREGROUNDCOLOR, draw::text()),
            disabled: pp::or(h, PP_MENUDISABLEDFGNDCOLOR, draw::GRAY_TEXT),
            hilite_bg: pp::or(h, PP_MENUHILITEBGNDCOLOR, draw::hilite()),
            hilite_fg: pp::or(h, PP_MENUHILITEFGNDCOLOR, draw::hilite_text()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn item(c: &mut Canvas, r: Rect, k: u32, attr: u16, text: &[u8], has_sub: bool, hilite: bool, col: &MenuColors, text_x: i32) {
    let disabled = attr & MIA_DISABLED != 0;
    let fg = if disabled {
        col.disabled
    } else if hilite {
        col.hilite_fg
    } else {
        col.fg
    };
    if hilite {
        c.fill(r, col.hilite_bg);
    }
    let f = c.font();
    let y = r.bottom + (r.height() - f.height) / 2 + f.descender;
    let (l, rt) = label(text);
    let px = crate::scale::px;
    if k == MS_ACTIONBAR {
        c.mnemonic_text(r.left + px(8), y, l, fg, r);
        return;
    }
    c.mnemonic_text(r.left + text_x, y, l, fg, r);
    if !rt.is_empty() {
        c.text(r.right - px(20) - f.text_width(rt), y, rt, fg, r);
    }
    if attr & MIA_CHECKED != 0 {
        // A check mark.
        crate::sysdraw::check_mark(c, r.left + px(3), r.bottom + r.height() / 2 - px(6), fg);
    }
    if has_sub {
        arrow(c, r, fg);
    }
}

/// A submenu's small triangle pointing right.
fn arrow(c: &mut Canvas, r: Rect, fg: u32) {
    let n = crate::scale::px(4);
    let (x, cy) = (r.right - crate::scale::px(12), r.bottom + r.height() / 2);
    for i in 0..n {
        c.fill(Rect::new(x + i, cy - n + 1 + i, x + i + 1, cy + n - i), fg);
    }
}

/// A title-bar button with its symbol.
fn title_button(c: &mut Canvas, r: Rect, id: u32, down: bool, maximized: bool, icon: u32) {
    let r = Rect::new(r.left + 1, r.bottom + 1, r.right - 1, r.top - 1);
    c.fill(r, draw::face());
    if down {
        c.sunken(r);
    } else {
        c.raised(r);
    }
    let (cx, cy) = (r.left + r.width() / 2, r.bottom + r.height() / 2);
    let k = draw::text();
    let px = crate::scale::px;
    // Lines `l` pels wide at a UI scale.
    let l = px(1);
    let outline = |c: &mut Canvas, r: Rect| {
        for i in 0..l {
            c.frame(Rect::new(r.left + i, r.bottom + i, r.right - i, r.top - i), k);
        }
    };
    match id {
        // The frame's mini icon, or a bar.
        SC_SYSMENU if icon != 0 && crate::pointer::draw_in(c, r, icon, true, false) => {}
        SC_SYSMENU => c.fill(Rect::new(r.left + px(4), cy - px(2), r.right - px(4), cy + px(2)), k),
        SC_MINIMIZE => c.fill(Rect::new(cx - px(2), cy - px(2), cx + px(2), cy + px(2)), k),
        SC_HIDE => c.fill(Rect::new(cx - px(5), cy - px(5), cx + px(5), cy - px(2)), k),
        SC_MAXIMIZE | SC_RESTORE if maximized || id == SC_RESTORE => {
            outline(c, Rect::new(cx - px(6), cy - px(5), cx + px(3), cy + px(3)));
            outline(c, Rect::new(cx - px(3), cy - px(2), cx + px(6), cy + px(6)));
        }
        SC_MAXIMIZE => {
            outline(c, Rect::new(cx - px(6), cy - px(6), cx + px(7), cy + px(7)));
            c.fill(Rect::new(cx - px(6), cy + px(7) - 2 * l, cx + px(7), cy + px(7)), k);
        }
        SC_CLOSE => {
            let n = px(4);
            for i in -n..=n {
                c.fill(Rect::new(cx + i, cy + i, cx + i + 2 * l, cy + i + l), k);
                c.fill(Rect::new(cx + i, cy - i, cx + i + 2 * l, cy - i + l), k);
            }
        }
        _ => {}
    }
}

// ---- Items ----

/// Find an item by id (in submenus too when `deep`): (menu, index).
fn find(h: u32, id: u16, deep: bool) -> Option<(u32, usize)> {
    let m = data(h)?;
    if let Some(i) = m.items.iter().position(|it| it.id == id) {
        return Some((h, i));
    }
    if deep {
        let subs: Vec<u32> = m.items.iter().map(|it| it.sub).filter(|&s| s != 0).collect();
        for s in subs {
            if let Some(r) = find(s, id, true) {
                return Some(r);
            }
        }
    }
    None
}

fn item_ref(h: u32, i: usize) -> Option<&'static mut Item> {
    data(h)?.items.get_mut(i)
}

pub fn item_disabled(h: u32, id: u32) -> bool {
    find(h, id as u16, true).and_then(|(m, i)| item_ref(m, i)).is_some_and(|it| it.attr & MIA_DISABLED != 0)
}

/// Enable or disable an item (in submenus too).
pub fn enable_item(h: u32, id: u32, on: bool) {
    if let Some((m, i)) = find(h, id as u16, true) {
        if let Some(it) = item_ref(m, i) {
            it.attr = if on { it.attr & !MIA_DISABLED } else { it.attr | MIA_DISABLED };
        }
        ctl::invalidate(m);
    }
}

/// Change an item's id (the maximize button becomes restore).
pub fn replace_id(h: u32, old: u32, new: u32) {
    if let Some(it) = find(h, old as u16, false).and_then(|(m, i)| item_ref(m, i)) {
        it.id = new as u16;
        ctl::invalidate(h);
    }
}

fn menu_item(m: u32, i: usize) -> MenuItem {
    let it = item_ref(m, i).expect("menu item");
    MenuItem { pos: i as i16, style: it.style, attr: it.attr, id: it.id, sub: it.sub, handle: it.handle }
}

fn remove(h: u32, id: u16, deep: bool, destroy_sub: bool) -> u32 {
    let Some((m, i)) = find(h, id, deep) else { return item_count(h) as u32 };
    let Some(md) = data(m) else { return 0 };
    let it = md.items.remove(i);
    if md.sel == Some(i) {
        md.sel = None;
    }
    if destroy_sub && it.sub != 0 {
        win::destroy(it.sub);
    }
    ctl::invalidate(m);
    if kind(m) == MS_TITLEBUTTON {
        frame::layout(ctl::parent(m));
    }
    item_count(m) as u32
}

/// MM_INSERTITEM: insert at MENUITEM.iPosition (MIT_END appends).
fn insert(h: u32, p: *const MenuItem, text: *const u8) -> u32 {
    if p.is_null() {
        return MIT_NONE;
    }
    let mut mi = unsafe { p.read_unaligned() };
    // As IBM's: an item that is none of text, bitmap, separator, owner
    // drawn or button separator is text (the Open Watcom GUI library
    // inserts its items with style 0), one with a submenu is MIS_SUBMENU.
    if mi.style & (MIS_TEXT | MIS_BITMAP | MIS_SEPARATOR | MIS_OWNERDRAW | 0x0200) == 0 {
        mi.style |= MIS_TEXT;
    }
    if mi.sub != 0 && st().desk.exists(mi.sub) {
        mi.style |= MIS_SUBMENU;
    }
    let t = if mi.style & (MIS_TEXT | MIS_BITMAP) != 0 && mi.style & MIS_BITMAP == 0 { ctl::cstr(text) } else { Vec::new() };
    let Some(m) = data(h) else { return MIT_NONE };
    let at = if mi.pos == MIT_END || mi.pos < 0 { m.items.len() } else { (mi.pos as usize).min(m.items.len()) };
    m.items.insert(at, Item { style: mi.style, attr: mi.attr, id: mi.id, text: t, sub: mi.sub, handle: mi.handle, size: None });
    if mi.sub != 0 {
        adopt_submenu(h, mi.sub);
    }
    ctl::invalidate(h);
    at as u32
}

/// A menu window given as an item's submenu (IBM's MenuInsertMenuItem):
/// owned by the menu, vertical (MS_ACTIONBAR off: WinCreateMenu makes
/// action bars), hidden, kept with the other hidden menus.
fn adopt_submenu(h: u32, sub: u32) {
    let bar = {
        let Some(w) = st().desk.get_mut(sub) else { return };
        w.owner = h;
        let bar = w.style & MS_ACTIONBAR != 0;
        if bar {
            w.style &= !(MS_ACTIONBAR | ws::VISIBLE);
        }
        bar
    };
    if bar {
        st().desk.set_parent(sub, HWND_DESKTOP);
    }
}

// ---- Menu mode ----

fn root() -> u32 {
    crate::state::menu_mode().as_ref().map_or(0, |m| m.root)
}

/// The owner that gets the root menu's notifications.
fn notify_target(root: u32) -> u32 {
    ctl::owner(root)
}

/// The chain of open menus from the root.
fn chain() -> Vec<u32> {
    let mut v = Vec::new();
    let mut cur = root();
    while cur != 0 && !v.contains(&cur) {
        v.push(cur);
        cur = data(cur).map_or(0, |m| m.open);
    }
    v
}

/// Rs2MenuHover(fOn) (private, for W32USER): menus of the calling thread's
/// queue follow the pointer, as Windows' do. OS/2's do only while a mouse
/// button is down.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MenuHover(on: u32) -> u32 {
    match st().my_queue_mut() {
        Some(q) => {
            q.menu_hover = on != 0;
            1
        }
        None => 0,
    }
}

fn hover() -> bool {
    st().my_queue_mut().is_some_and(|q| q.menu_hover)
}

/// The default item of a conditional cascade (a submenu of style
/// MS_CONDITIONALCASCADE that was given one by MM_SETDEFAULTITEMID).
/// Such a submenu shows when its item's arrow, drawn as a button, is
/// pressed; the item's text stands for the default item.
fn conditional(sub: u32) -> Option<usize> {
    if sub == 0 || ctl::style(sub) & MS_CONDITIONALCASCADE == 0 {
        return None;
    }
    let m = data(sub)?;
    m.items.iter().position(|it| it.style & MIS_SEPARATOR == 0 && it.id as u32 == m.default_id)
}

/// The arrow's button in the rectangle of a conditional cascade's item.
fn arrow_button(r: Rect) -> Rect {
    Rect::new(r.right - r.height(), r.bottom + 1, r.right - 1, r.top - 1)
}

/// Does a press at screen point `p` on item `i` of `h` show its submenu?
fn drops_at(h: u32, i: usize, p: Point) -> bool {
    let Some(it) = item_ref(h, i) else { return false };
    if conditional(it.sub).is_none() || horizontal(h) {
        return true;
    }
    let o = st().desk.screen_rect(h);
    rects(h).get(i).is_some_and(|&r| p.x - o.left >= arrow_button(r).left)
}

/// Enter menu mode on `h` with item `sel` highlighted (and its submenu
/// shown when `drop`).
fn start(h: u32, sel: Option<usize>, drop: bool) {
    if root() != 0 {
        end(None, false);
    }
    let s = st();
    *crate::state::menu_mode() = Some(Mode { root: h });
    s.capture = h;
    // As in PM, the focus window keeps the focus (it gets no
    // WM_SETFOCUS); the queue's keys go to the menu meanwhile.
    // WM_INITMENU comes as IBM's MenuSummon sends it: for a menu that is
    // shown (a pop-up menu here, a pull-down in open_sub), never for an
    // action bar or a title button entering menu mode. EPM takes a
    // WM_INITMENU whose menu is not FID_MENU for one of its pull-downs
    // and hangs its own data on it: a click on its tool bar (an action
    // bar with an id of its own) ended EPM.
    if !horizontal(h) {
        send(notify_target(h), WM_INITMENU, ctl::id(h), h);
    }
    if let Some(i) = sel {
        select(h, i);
        if drop {
            open_sub(h, i, false);
        }
    }
    ctl::invalidate(h);
}

/// Start menu mode on a menu bar or title button from the keyboard
/// (F10, Alt+Space): a title button drops its menu at once.
pub fn start_bar(h: u32) {
    if h == 0 || !is_menu(h) {
        return;
    }
    if root() == h {
        end(None, false);
        return;
    }
    let first = data(h).and_then(|m| m.items.iter().position(selectable));
    let drop = kind(h) == MS_TITLEBUTTON;
    start(h, first, drop);
    if drop {
        if let Some(sub) = data(h).map(|m| m.open).filter(|&s| s != 0) {
            select_first(sub);
        }
    }
}

/// Alt+letter on a frame: open the menu bar item with that mnemonic.
/// Has menu `bar` a selectable item with mnemonic `c` (lower case)?
pub fn has_mnemonic(bar: u32, c: u8) -> bool {
    data(bar).is_some_and(|m| m.items.iter().any(|it| selectable(it) && draw::mnemonic(&it.text) == Some(c)))
}

pub fn open_mnemonic(bar: u32, c: u8) -> bool {
    let Some(i) = data(bar).and_then(|m| m.items.iter().position(|it| selectable(it) && draw::mnemonic(&it.text) == Some(c))) else {
        return false;
    };
    start(bar, Some(i), true);
    if let Some(sub) = data(bar).map(|m| m.open).filter(|&s| s != 0) {
        select_first(sub);
    }
    true
}

/// Highlight item `i` of menu `h` (closing another item's submenu).
fn select(h: u32, i: usize) {
    let Some(m) = data(h) else { return };
    if m.sel == Some(i) {
        return;
    }
    m.sel = Some(i);
    let open = m.open;
    if open != 0 && m.items.get(i).map_or(true, |it| it.sub != open) {
        close_from(h);
    }
    ctl::invalidate(h);
    let id = data(h).and_then(|m| m.items.get(i)).map_or(0, |it| it.id as u32);
    send(notify_target(root()), WM_MENUSELECT, mp(id, 0), h);
}

fn select_first(h: u32) {
    if let Some(i) = data(h).and_then(|m| m.items.iter().position(selectable)) {
        select(h, i);
    }
}

/// Move the highlight by `d` items, skipping separators.
fn step(h: u32, d: i32) {
    let Some(m) = data(h) else { return };
    let n = m.items.len() as i32;
    if n == 0 {
        return;
    }
    let mut i = m.sel.map_or(if d > 0 { -1 } else { n }, |s| s as i32);
    for _ in 0..n {
        i = (i + d).rem_euclid(n);
        if m.items.get(i as usize).is_some_and(selectable) {
            break;
        }
    }
    select(h, i as usize);
}

/// Show the submenu of item `i` of `h`; false when it is not shown. As
/// IBM's MenuSummon, WM_INITMENU goes out first and a submenu without
/// items (also after that) stays hidden: the item then acts as one
/// without a submenu (MenuButtonUp). EPM's tool bar (UCMenus) gives each
/// button an empty submenu.
fn open_sub(h: u32, i: usize, first: bool) -> bool {
    let Some(it) = data(h).and_then(|m| m.items.get(i)) else { return false };
    let (sub, id) = (it.sub, it.id);
    if sub == 0 || it.attr & MIA_DISABLED != 0 {
        return false;
    }
    if data(h).is_some_and(|m| m.open == sub) {
        return true;
    }
    close_from(h);
    send(notify_target(root()), WM_INITMENU, id as u32, sub);
    if item_count(sub) == 0 {
        return false;
    }
    // A submenu made by WinCreateMenu (an action bar there, and a child
    // of the window given: VisualAge Smalltalk makes its pull-downs with
    // the menu bar as parent) drops down as a vertical menu on the
    // desktop, where the position is reckoned.
    if horizontal(sub) || ctl::parent(sub) != HWND_DESKTOP {
        if let Some(w) = st().desk.get_mut(sub) {
            w.style &= !(MS_ACTIONBAR | MS_TITLEBUTTON | ws::VISIBLE);
        }
        st().desk.set_parent(sub, HWND_DESKTOP);
    }
    let r = rects(h).get(i).copied().unwrap_or_default();
    let sr = st().desk.screen_rect(h);
    let (w, hh) = popup_size(sub);
    let (sw, sh) = (st().surface.width, st().surface.height);
    let (mut left, mut top) = if horizontal(h) { (sr.left + r.left, sr.bottom + r.bottom) } else { (sr.left + r.right - 3, sr.bottom + r.top + 3) };
    if top - hh < 0 {
        top = if horizontal(h) { (sr.bottom + r.top + hh).min(sh) } else { hh.min(sh) };
    }
    left = left.clamp(0, (sw - w).max(0));
    if let Some(m) = data(sub) {
        m.sel = None;
        m.open = 0;
    }
    st().desk.set_pos(sub, left, top - hh, w, hh);
    st().desk.to_top(sub);
    adopt(sub, h);
    win::show(sub, true);
    if let Some(m) = data(h) {
        m.open = sub;
    }
    if first {
        select_first(sub);
    }
    true
}

/// Hide the submenus open below `h`.
fn close_from(h: u32) {
    let Some(m) = data(h) else { return };
    let open = core::mem::take(&mut m.open);
    if open != 0 {
        close_from(open);
        if let Some(sm) = data(open) {
            sm.sel = None;
        }
        win::show(open, false);
    }
}

/// Leave menu mode; `chosen` is the item picked (menu, index).
fn end(chosen: Option<(u32, usize)>, pointer: bool) {
    let Some(mode) = crate::state::menu_mode().take() else { return };
    let r = mode.root;
    close_from(r);
    if let Some(m) = data(r) {
        m.sel = None;
    }
    ctl::invalidate(r);
    if kind(r) == 0 {
        win::show(r, false);
    }
    let s = st();
    if s.capture == r {
        s.capture = 0;
    }
    let target = notify_target(r);
    send(target, WM_MENUEND, ctl::id(r), r);
    let Some((m, i)) = chosen else { return };
    let Some(it) = item_ref(m, i) else { return };
    let (id, style) = (it.id as u32, it.style);
    if send(target, WM_MENUSELECT, mp(id, 1), m) == 0 {
        return;
    }
    let msg = if style & MIS_SYSCOMMAND != 0 {
        WM_SYSCOMMAND
    } else if style & MIS_HELP != 0 {
        WM_HELP
    } else {
        WM_COMMAND
    };
    post(target, msg, id, mp(CMDSRC_MENU, pointer as u32));
}

/// Choose an item: open its submenu, or end menu mode with it.
fn choose(h: u32, i: usize, pointer: bool) {
    let Some(it) = item_ref(h, i) else { return };
    if !selectable(it) || it.attr & MIA_DISABLED != 0 {
        return;
    }
    if let Some(d) = conditional(it.sub) {
        return choose(it.sub, d, pointer);
    }
    if it.sub != 0 && open_sub(h, i, !pointer) {
        return;
    }
    end(Some((h, i)), pointer);
}

/// The open menu (deepest first) and item under a screen point.
fn hit(p: Point) -> Option<(u32, Option<usize>)> {
    for m in chain().into_iter().rev() {
        let r = st().desk.screen_rect(m);
        if r.contains(p) {
            let i = item_at(m, Point::new(p.x - r.left, p.y - r.bottom)).filter(|&i| item_ref(m, i).is_some_and(|it| selectable(it)));
            return Some((m, i));
        }
    }
    None
}

fn screen_point(h: u32, mp1: u32) -> Point {
    let o = st().desk.origin(h);
    let p = ctl::mouse_pos(mp1);
    Point::new(p.x + o.x, p.y + o.y)
}

fn button_down(h: u32, mp1: u32, dbl: bool) {
    let p = screen_point(h, mp1);
    if root() == 0 {
        let i = item_at(h, ctl::mouse_pos(mp1)).filter(|&i| item_ref(h, i).is_some_and(|it| selectable(it)));
        if dbl && kind(h) == MS_TITLEBUTTON && i.and_then(|i| item_ref(h, i)).is_some_and(|it| it.id as u32 == SC_SYSMENU) {
            post(ctl::owner(h), WM_SYSCOMMAND, SC_CLOSE, mp(CMDSRC_MENU, 1));
            return;
        }
        start(h, i, true);
        return;
    }
    let r = root();
    match hit(p) {
        None => end(None, true),
        Some((m, Some(i))) => {
            let it = item_ref(m, i).map(|it| (it.sub, it.id as u32));
            if dbl && m == r && kind(r) == MS_TITLEBUTTON && it.is_some_and(|x| x.1 == SC_SYSMENU) {
                end(None, true);
                post(ctl::owner(r), WM_SYSCOMMAND, SC_CLOSE, mp(CMDSRC_MENU, 1));
                return;
            }
            let was_open = data(m).is_some_and(|d| d.sel == Some(i) && d.open != 0);
            if m == r && horizontal(r) && was_open {
                close_from(r);
                ctl::invalidate(r);
                return;
            }
            select(m, i);
            if drops_at(m, i, p) {
                open_sub(m, i, false);
            }
        }
        Some((_, None)) => {}
    }
}

fn button_up(h: u32, mp1: u32) {
    if root() == 0 {
        return;
    }
    let p = screen_point(h, mp1);
    if let Some((m, Some(i))) = hit(p) {
        // An item whose submenu is not down (an empty one) is chosen.
        let (sub, enabled) = item_ref(m, i).map_or((0, false), |it| (it.sub, it.attr & MIA_DISABLED == 0));
        let down = data(m).is_some_and(|d| d.open == sub);
        if sub == 0 {
            choose(m, i, true);
        } else if let (Some(d), true, false) = (conditional(sub), enabled, down) {
            if data(m).is_some_and(|x| x.sel == Some(i)) {
                choose(sub, d, true);
            }
        } else if down && !hover() {
            // The submenu stays, its first item highlighted.
            if data(sub).is_some_and(|d| d.sel.is_none()) {
                select_first(sub);
            }
        } else if enabled && data(m).is_some_and(|d| d.open != sub) && item_count(sub) == 0 {
            end(Some((m, i)), true);
        }
    }
}

fn mouse_move(h: u32, mp1: u32) {
    let r = root();
    if r == 0 {
        return;
    }
    if st().buttons & 3 == 0 && !hover() {
        return;
    }
    let p = screen_point(h, mp1);
    let Some((m, Some(i))) = hit(p) else { return };
    let dropped = data(r).is_some_and(|d| d.open != 0);
    if m == r && horizontal(r) && !dropped && st().buttons & 1 == 0 {
        return;
    }
    select(m, i);
    if (!horizontal(m) || dropped || st().buttons & 1 != 0) && drops_at(m, i, p) {
        open_sub(m, i, false);
    }
}

const VK_F1: u32 = 0x20;

fn key(mp1: u32, mp2: u32) -> bool {
    let k = Key::from(mp1, mp2);
    if k.up() {
        return true;
    }
    let ch = chain();
    let Some(&deep) = ch.last() else { return false };
    let r = ch[0];
    let bar = horizontal(r);
    let sel = data(deep).and_then(|m| m.sel);
    match k.vk {
        VK_ESC => {
            if ch.len() > 1 {
                close_from(ch[ch.len() - 2]);
                if !bar && ch.len() == 2 {
                    end(None, false);
                }
            } else {
                end(None, false);
            }
        }
        VK_F10 => end(None, false),
        // F1: help on the selected item, after menu mode ends.
        VK_F1 => {
            let id = sel.and_then(|i| item_ref(deep, i)).map_or(0xffff, |it| it.id as u32);
            let mut rect = crate::help::screen_rect(deep);
            if let Some(r) = sel.and_then(|i| rects(deep).get(i).copied()) {
                let (x, y) = (rect.left, rect.bottom);
                rect = crate::gpiapi::RectL { left: x + r.left, bottom: y + r.bottom, right: x + r.right, top: y + r.top };
            }
            end(None, false);
            crate::help::menu_help(deep, id, rect);
        }
        VK_UP | VK_DOWN => {
            if horizontal(deep) {
                if let Some(i) = sel {
                    open_sub(deep, i, true);
                }
            } else {
                step(deep, if k.vk == VK_DOWN { 1 } else { -1 });
            }
        }
        VK_LEFT | VK_RIGHT => {
            let right = k.vk == VK_RIGHT;
            let sub_of_sel = sel.and_then(|i| item_ref(deep, i)).map_or(0, |it| it.sub);
            if !horizontal(deep) && right && sub_of_sel != 0 {
                open_sub(deep, sel.unwrap_or(0), true);
            } else if !horizontal(deep) && !right && ch.len() > 2 {
                close_from(ch[ch.len() - 2]);
            } else if bar {
                let dropped = ch.len() > 1;
                close_from(r);
                step(r, if right { 1 } else { -1 });
                if dropped {
                    if let Some(i) = data(r).and_then(|m| m.sel) {
                        open_sub(r, i, true);
                    }
                }
            }
        }
        VK_NEWLINE | VK_ENTER => {
            if let Some(i) = sel {
                choose(deep, i, false);
            }
        }
        _ => {
            let c = k.letter(mp1);
            if c == 0 {
                return false;
            }
            let found = data(deep).and_then(|m| m.items.iter().position(|it| selectable(it) && draw::mnemonic(&it.text) == Some(c)));
            if let Some(i) = found {
                select(deep, i);
                choose(deep, i, false);
            }
        }
    }
    true
}

/// Windows destroyed: leave menu mode if its root went.
pub fn forget(gone: &[u32]) {
    for q in st().queues.values_mut() {
        if q.menu_mode.as_ref().is_some_and(|m| gone.contains(&m.root)) {
            q.menu_mode = None;
        }
    }
}

// ---- The window procedure ----

pub extern "C" fn menu_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    match msg {
        WM_CREATE => {
            ctl::set_data(h, Menu::default());
            if mp1 != 0 {
                let p = mp1 as *const u8;
                let cb = unsafe { (p as *const u16).read_unaligned() } as usize;
                if let Some(items) = res::parse_menu(unsafe { core::slice::from_raw_parts(p, cb) }) {
                    fill(h, &items);
                }
            }
            0
        }
        WM_DESTROY => {
            if root() == h {
                end(None, false);
            }
            let subs: Vec<u32> = data(h).map_or(Vec::new(), |m| m.items.iter().map(|i| i.sub).filter(|&s| s != 0).collect());
            for s in subs {
                win::destroy(s);
            }
            0
        }
        WM_PAINT => {
            paint(h);
            0
        }
        WM_BUTTON1DOWN | WM_BUTTON1DBLCLK => {
            button_down(h, mp1, msg == WM_BUTTON1DBLCLK);
            1
        }
        WM_BUTTON1UP => {
            button_up(h, mp1);
            1
        }
        WM_MOUSEMOVE => {
            mouse_move(h, mp1);
            1
        }
        WM_CHAR => {
            if root() != 0 {
                return key(mp1, mp2) as u32;
            }
            WinDefWindowProc(h, msg, mp1, mp2)
        }
        WM_QUERYDLGCODE => DLGC_MENU,
        MM_INSERTITEM => insert(h, mp1 as *const MenuItem, mp2 as *const u8),
        MM_DELETEITEM => remove(h, lo(mp1) as u16, hi(mp1) != 0, true),
        MM_REMOVEITEM => remove(h, lo(mp1) as u16, hi(mp1) != 0, false),
        MM_QUERYITEM => {
            let Some((m, i)) = find(h, lo(mp1) as u16, hi(mp1) != 0) else { return 0 };
            if mp2 != 0 {
                unsafe { (mp2 as *mut MenuItem).write_unaligned(menu_item(m, i)) };
            }
            1
        }
        MM_SETITEM => {
            if mp2 == 0 {
                return 0;
            }
            let mi = unsafe { (mp2 as *const MenuItem).read_unaligned() };
            let Some((m, i)) = find(h, mi.id, hi(mp1) != 0) else { return 0 };
            if let Some(it) = item_ref(m, i) {
                (it.style, it.attr, it.sub, it.handle) = (mi.style, mi.attr, mi.sub, mi.handle);
                it.size = None;
            }
            // As IBM's MenuSetItem: the submenu is owned by this menu.
            if mi.sub != 0 {
                if let Some(w) = st().desk.get_mut(mi.sub) {
                    w.owner = m;
                }
            }
            ctl::invalidate(m);
            1
        }
        MM_QUERYITEMCOUNT => item_count(h) as u32,
        MM_ITEMIDFROMPOSITION => data(h).and_then(|m| m.items.get(mp1 as i16 as usize)).map_or(MIT_NONE, |it| it.id as u32),
        MM_ITEMPOSITIONFROMID => find(h, lo(mp1) as u16, hi(mp1) != 0).map_or(MIT_NONE, |(_, i)| i as u32),
        MM_QUERYITEMATTR => find(h, lo(mp1) as u16, hi(mp1) != 0).and_then(|(m, i)| item_ref(m, i)).map_or(0, |it| (it.attr as u32) & mp2),
        MM_SETITEMATTR => {
            let Some((m, i)) = find(h, lo(mp1) as u16, hi(mp1) != 0) else { return 0 };
            let (mask, val) = (lo(mp2) as u16, hi(mp2) as u16);
            if let Some(it) = item_ref(m, i) {
                it.attr = (it.attr & !mask) | (val & mask);
            }
            ctl::invalidate(m);
            1
        }
        MM_ISITEMVALID => find(h, lo(mp1) as u16, hi(mp1) != 0).and_then(|(m, i)| item_ref(m, i)).is_some_and(|it| it.attr & MIA_DISABLED == 0) as u32,
        MM_QUERYITEMTEXT => {
            let Some(it) = find(h, lo(mp1) as u16, true).and_then(|(m, i)| item_ref(m, i)) else { return 0 };
            ctl::copy_out(&it.text, hi(mp1) as usize, mp2 as *mut u8)
        }
        MM_QUERYITEMTEXTLENGTH => find(h, lo(mp1) as u16, true).and_then(|(m, i)| item_ref(m, i)).map_or(0, |it| it.text.len() as u32),
        MM_SETITEMTEXT => {
            let Some((m, i)) = find(h, lo(mp1) as u16, true) else { return 0 };
            if let Some(it) = item_ref(m, i) {
                it.text = ctl::cstr(mp2 as *const u8);
            }
            ctl::invalidate(m);
            1
        }
        MM_SETITEMHANDLE => {
            let Some(it) = find(h, lo(mp1) as u16, true).and_then(|(m, i)| item_ref(m, i)) else { return 0 };
            it.handle = mp2;
            it.size = None;
            1
        }
        MM_QUERYITEMRECT => {
            let Some((m, i)) = find(h, lo(mp1) as u16, hi(mp1) != 0) else { return 0 };
            // As IBM's MenuGetMenuItemRect: a menu not formatted yet is
            // first (owner-drawn items measured with WM_MEASUREITEM).
            measure(m);
            let r = rects(m).get(i).copied().unwrap_or_default();
            if mp2 != 0 {
                unsafe { (mp2 as *mut crate::gpiapi::RectL).write_unaligned(crate::gpiapi::RectL::from(r)) };
            }
            1
        }
        MM_SELECTITEM => {
            let id = lo(mp1) as i16;
            if id == -1 {
                if let Some(m) = data(h) {
                    m.sel = None;
                }
                ctl::invalidate(h);
                return 1;
            }
            let Some((m, i)) = find(h, id as u16, hi(mp1) != 0) else { return 0 };
            if root() == 0 {
                start(h, None, false);
            }
            select(m, i);
            1
        }
        MM_QUERYSELITEMID => data(h).and_then(|m| m.sel.and_then(|i| m.items.get(i))).map_or(MIT_NONE, |it| it.id as u32),
        MM_STARTMENUMODE => {
            let first = data(h).and_then(|m| m.items.iter().position(selectable));
            start(h, first, lo(mp1) != 0);
            1
        }
        MM_ENDMENUMODE => {
            end(None, false);
            1
        }
        MM_QUERYDEFAULTITEMID => data(h).map_or(0, |m| m.default_id),
        MM_SETDEFAULTITEMID => {
            if let Some(m) = data(h) {
                m.default_id = mp1;
            }
            1
        }
        _ => WinDefWindowProc(h, msg, mp1, mp2),
    }
}
