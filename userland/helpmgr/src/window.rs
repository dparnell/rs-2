//! The help window: a frame whose client shows a panel (a page laid out
//! by `ipf::layout`, scrolled, with its links reachable by mouse and Tab)
//! or a list (contents, index, search results), with Previous, Search,
//! Index and Contents push buttons below, and IBM's menu bar (see
//! services.rs). Following a link or choosing a list entry remembers
//! where the window was, for Previous (or Esc).

use crate::pm::*;
use crate::render::{Bitmaps, Draw, Gpi};
use crate::services::{self as sv};
use crate::{Instance, PanelRef, HM_INFORM};
use alloc::vec;
use alloc::vec::Vec;
use ipf::layout::{layout_items, Hit, Options, Page};
use ipf::text::{decode, expand_ddf, Item, LinkData, Target};

const CLIENT: &[u8] = b"HMHelpWindow\0";
const PANEL: &[u8] = b"HMHelpPanel\0";
const FID_CLIENT: u32 = 0x8008;

const ID_PANEL: u32 = 10;
const ID_SCROLL: u32 = 11;
const ID_LIST: u32 = 12;
const ID_ENTRY: u32 = 13;
const ID_LIBS: u32 = 14;
const ID_HSCROLL: u32 = 15;
/// The navigation pane's list (an HTML Help file's tabs).
const ID_NAV: u32 = 16;
/// Show or hide the navigation pane.
const ID_SHOWHIDE: u32 = 6;
const ID_PREVIOUS: u32 = 1;
const ID_SEARCH: u32 = 2;
const ID_INDEX: u32 = 4;
const ID_CONTENTS: u32 = 5;
const BUTTONS: [(u32, &[u8]); 4] =
    [(ID_PREVIOUS, b"~Previous\0"), (ID_SEARCH, b"~Search...\0"), (ID_INDEX, b"~Index\0"), (ID_CONTENTS, b"~Contents\0")];

const BUTTON_ROW: i32 = 34;
/// The navigation pane's width and its tabs' height.
const NAV_W: i32 = 230;
const TAB_H: i32 = 24;

/// A tab of the navigation pane.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Contents,
    Index,
}
const ENTRY_ROW: i32 = 30;

/// What the window shows.
#[derive(Clone, PartialEq, Eq)]
enum Mode {
    Panel(PanelRef),
    Contents,
    Index,
    Search(Vec<u8>),
    /// The panels viewed, the last first (IBM's history window).
    Viewed,
    /// The directories of HELP or BOOKSHELF; the ones marked are searched
    /// too (IBM's library list window).
    Libraries,
}

/// The most viewed pages kept (IBM's AddToHistory).
const VIEWED_MAX: usize = 50;

struct View {
    inst: *mut Instance,
    frame: u32,
    client: u32,
    panel: u32,
    scroll: u32,
    hscroll: u32,
    list: u32,
    entry: u32,
    mode: Mode,
    history: Vec<(Mode, i32)>,
    page: Option<Page<'static>>,
    /// The document of the page's panel (pages borrow it).
    text: Option<crate::library::PanelDoc>,
    /// Width the page was laid out for.
    page_width: i32,
    top: i32,
    /// Pels scrolled to the left.
    left: i32,
    /// The panel's window style word (titlebar=, scroll=, rules=: see
    /// `frame_flags`), and the one a link gives the next panel.
    style: u16,
    next_style: Option<u16>,
    /// A viewport's frame creation flags.
    fcf: u32,
    line: i32,
    sel: Option<u16>,
    /// The panels of the list's rows.
    rows: Vec<PanelRef>,
    bitmaps: Bitmaps,
    /// Dynamic data's metafiles as bitmaps (until the page is laid out
    /// again).
    metafiles: crate::render::MetaBitmaps,
    /// A footnote window: one panel, no buttons.
    footnote: bool,
    /// A window of its own in the help window (a viewport).
    vp: Option<Viewport>,
    /// Frames of the page's application-controlled viewports.
    acvps: Vec<u32>,
    /// The fonts of the page (font table and dynamic data).
    fonts: Vec<crate::render::FontSpec>,
    /// The dynamic data of the panel's `:ddf.`s: resource id, the text
    /// (pages borrow it) and whether it is still valid.
    ddf: Vec<(u16, alloc::boxed::Box<[u8]>, bool)>,
    /// The panels viewed, the last first.
    viewed: Vec<PanelRef>,
    /// The contents entries whose children show (None: all of them).
    expanded: Option<Vec<PanelRef>>,
    /// The library list and the directories marked in it.
    libs: u32,
    lib_dirs: Vec<Vec<u8>>,
    marked: Vec<Vec<u8>>,
    /// An HTML Help file's navigation pane (HTML Help's tabs): its list,
    /// the panels of its rows, the books opened in its contents, whether
    /// it shows, its tab, and a refill under way (its selections are not
    /// the user's).
    nav: u32,
    nav_rows: Vec<PanelRef>,
    nav_open: Vec<PanelRef>,
    nav_shown: bool,
    tab: Tab,
    nav_filling: bool,
}

impl View {
    fn inst(&self) -> &'static mut Instance {
        unsafe { &mut *self.inst }
    }
}

fn view(h: u32) -> Option<&'static mut View> {
    let p = unsafe { WinQueryWindowULong(h, QWL_USER) } as *mut View;
    if p.is_null() { None } else { Some(unsafe { &mut *p }) }
}

fn view_of(inst: &Instance) -> Option<&'static mut View> {
    if inst.frame == 0 {
        return None;
    }
    view(unsafe { WinWindowFromID(inst.frame, FID_CLIENT) })
}

pub fn register(hab: u32) {
    unsafe {
        WinRegisterClass(hab, CLIENT.as_ptr(), client_proc, WS_CLIPCHILDREN, 4);
        WinRegisterClass(hab, PANEL.as_ptr(), panel_proc, 0, 4);
    }
}

/// The instance whose help (or footnote) window `h` is in.
pub fn help_window_instance(h: u32) -> Option<&'static mut Instance> {
    crate::instances().iter().copied().find(|&p| {
        let (f, n) = unsafe { ((*p).frame, (*p).footnote) };
        (f != 0 && is_inside(h, f)) || (n != 0 && is_inside(h, n))
    }).map(|p| unsafe { &mut *p })
}

fn is_inside(mut h: u32, f: u32) -> bool {
    for _ in 0..32 {
        if h == 0 || h == HWND_DESKTOP {
            return false;
        }
        if h == f {
            return true;
        }
        h = unsafe { WinQueryWindow(h, QW_PARENT) };
    }
    false
}

fn child(parent: u32, class: &[u8], text: &[u8], style: u32, id: u32) -> u32 {
    let t = z(text);
    unsafe {
        WinCreateWindow(parent, class.as_ptr(), t.as_ptr(), style, 0, 0, 0, 0, parent, HWND_TOP, id, core::ptr::null(), core::ptr::null())
    }
}

/// The help window of `inst`, made if there is none.
fn ensure(inst: &mut Instance) -> &'static mut View {
    if let Some(v) = view_of(inst) {
        return v;
    }
    let v = make(inst, false, HWND_DESKTOP, STYLE_DEFAULT);
    inst.frame = v.frame;
    inst.compat[0x26..0x2a].copy_from_slice(&v.frame.to_le_bytes());
    // On the right of the screen, as IBM's help windows come up.
    let (sw, sh) = (sysval(SV_CXSCREEN), sysval(SV_CYSCREEN));
    let cx = (sw * 11 / 20).clamp(320.min(sw), 680);
    let cy = (sh * 3 / 4).clamp(240.min(sh), 640);
    unsafe { WinSetWindowPos(v.frame, HWND_TOP, sw - cx - 16, sh - cy - 32, cx, cy, SWP_SIZE | SWP_MOVE) };
    v
}

/// The footnote window of `inst` (made if there is none), over the
/// middle of the help window.
fn ensure_footnote(inst: &mut Instance) -> &'static mut View {
    if inst.footnote != 0 {
        if let Some(v) = view(unsafe { WinWindowFromID(inst.footnote, FID_CLIENT) }) {
            return v;
        }
    }
    let v = make(inst, true, HWND_DESKTOP, STYLE_DEFAULT);
    inst.footnote = v.frame;
    let mut swp = Swp::default();
    unsafe { WinQueryWindowPos(inst.frame, &mut swp) };
    let (cx, cy) = ((swp.cx * 3 / 4).max(240), (swp.cy * 2 / 5).max(120));
    unsafe { WinSetWindowPos(v.frame, HWND_TOP, swp.x + (swp.cx - cx) / 2, swp.y + (swp.cy - cy) / 2, cx, cy, SWP_SIZE | SWP_MOVE) };
    v
}

/// A help or footnote window, or (in `parent`, a help window's client) a
/// viewport with the frame controls of window style `style`.
fn make(inst: &mut Instance, footnote: bool, parent: u32, style: u16) -> &'static mut View {
    let mut fcf = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_NOBYTEALIGN;
    if parent != HWND_DESKTOP {
        fcf = frame_flags(style);
    } else if !footnote {
        fcf |= FCF_MINBUTTON | FCF_MAXBUTTON | FCF_TASKLIST;
    }
    let mut client = 0u32;
    let title: &[u8] = if footnote { b"Footnote\0" } else { b"Help\0" };
    let frame = unsafe {
        WinCreateStdWindow(parent, WS_CLIPSIBLINGS, &mut { fcf }, CLIENT.as_ptr(), title.as_ptr(), WS_CLIPCHILDREN, 0, 0, &mut client)
    };
    let v = alloc::boxed::Box::into_raw(alloc::boxed::Box::new(View {
        inst: inst as *mut Instance,
        frame,
        client,
        panel: 0,
        scroll: 0,
        hscroll: 0,
        list: 0,
        entry: 0,
        mode: Mode::Contents,
        history: Vec::new(),
        page: None,
        text: None,
        page_width: 0,
        top: 0,
        left: 0,
        style: STYLE_DEFAULT,
        next_style: None,
        fcf,
        line: 16,
        sel: None,
        rows: Vec::new(),
        bitmaps: Bitmaps::new(),
        metafiles: Vec::new(),
        footnote,
        vp: None,
        acvps: Vec::new(),
        fonts: Vec::new(),
        ddf: Vec::new(),
        viewed: Vec::new(),
        expanded: None,
        libs: 0,
        lib_dirs: Vec::new(),
        marked: Vec::new(),
        nav: 0,
        nav_rows: Vec::new(),
        nav_open: Vec::new(),
        nav_shown: false,
        tab: Tab::Contents,
        nav_filling: false,
    }));
    unsafe { WinSetWindowULong(client, QWL_USER, v as u32) };
    let v = unsafe { &mut *v };
    v.panel = child(client, PANEL, b"", WS_VISIBLE | WS_TABSTOP, ID_PANEL);
    unsafe { WinSetWindowULong(v.panel, QWL_USER, v as *mut View as u32) };
    // Scroll bars and lists are #8 and #7, entry fields #6, buttons #3.
    v.scroll = child(client, b"#8\0", b"", WS_VISIBLE | 1, ID_SCROLL);
    v.hscroll = child(client, b"#8\0", b"", 0, ID_HSCROLL);
    if !footnote && parent == HWND_DESKTOP {
        v.list = child(client, b"#7\0", b"", WS_TABSTOP, ID_LIST);
        v.entry = child(client, b"#6\0", b"", WS_TABSTOP | ES_AUTOSCROLL | ES_MARGIN, ID_ENTRY);
        send(v.entry, EM_SETTEXTLIMIT, 128, 0);
        for (id, text) in BUTTONS {
            child(client, b"#3\0", &text[..text.len() - 1], WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON | BS_NOPOINTERFOCUS, id);
        }
        v.libs = child(client, b"#7\0", b"", WS_TABSTOP | LS_MULTIPLESEL, ID_LIBS);
        if html_help(inst) {
            v.nav = child(client, b"#7\0", b"", WS_VISIBLE | WS_TABSTOP, ID_NAV);
            child(client, b"#3\0", b"~Hide", WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON | BS_NOPOINTERFOCUS, ID_SHOWHIDE);
            v.nav_shown = true;
            fill_nav(v);
        }
        sv::attach_menu(inst.hab, frame, inst.book);
    }
    v
}

/// Show and activate the window.
fn activate(v: &View) {
    activate_now(v);
    // Again once the current message is done: a request from an
    // application's menu ends menu mode and reactivates its frame after
    // the help manager has shown the window.
    post(v.client, WM_ACTIVATE_LATER, 0, 0);
}

/// Posted by activate().
const WM_ACTIVATE_LATER: u32 = 0x1000 + 0x31;

fn activate_now(v: &View) {
    unsafe {
        WinSetWindowPos(v.frame, HWND_TOP, 0, 0, 0, 0, SWP_SHOW | SWP_ZORDER | SWP_ACTIVATE);
        // A topic chosen in the navigation pane leaves the focus there.
        if v.nav != 0 && WinQueryFocus(HWND_DESKTOP) == v.nav {
            return;
        }
        WinSetFocus(HWND_DESKTOP, match v.mode {
            Mode::Panel(_) => v.panel,
            Mode::Search(_) => v.entry,
            Mode::Libraries => v.libs,
            _ => v.list,
        });
    }
}

fn notify(inst: &Instance, code: u32) {
    if inst.app_window() != 0 && !inst.book {
        send(inst.app_window(), crate::HM_NOTIFY, code, inst.frame);
    }
}

// ---- Panels ----

/// Show panel `p`, remembering the current view for Previous.
pub fn show_panel(inst: &mut Instance, p: PanelRef, remember: bool) {
    let v = ensure(inst);
    go(v, Mode::Panel(p), remember);
    notify(inst, crate::OPEN_PAGE);
}

pub fn show_contents(inst: &mut Instance) {
    let v = ensure(inst);
    go(v, Mode::Contents, true);
    notify(inst, crate::OPEN_TOC);
}

pub fn show_index(inst: &mut Instance) {
    let v = ensure(inst);
    go(v, Mode::Index, true);
    notify(inst, crate::OPEN_INDEX);
}

/// Show footnote `p` in the footnote window.
fn show_footnote(inst: &mut Instance, p: PanelRef) {
    let v = ensure_footnote(inst);
    v.mode = Mode::Panel(p);
    v.top = 0;
    enter(v);
    activate(v);
}

fn close_footnote(inst: &mut Instance) {
    if inst.footnote != 0 {
        let f = inst.footnote;
        inst.footnote = 0;
        unsafe { WinDestroyWindow(f) };
    }
}

pub fn close(inst: &mut Instance) {
    close_footnote(inst);
    if inst.frame != 0 {
        let f = inst.frame;
        inst.frame = 0;
        unsafe { WinDestroyWindow(f) };
    }
}

fn go(v: &mut View, mode: Mode, remember: bool) {
    let first = v.page.is_none() && v.rows.is_empty() && v.history.is_empty();
    if remember && !first && v.mode != mode {
        v.history.push((v.mode.clone(), v.top));
    }
    if let Mode::Panel(p) = mode {
        viewed(v, p);
    }
    v.mode = mode;
    v.top = 0;
    enter(v);
    activate(v);
    open_auto(v);
}

/// A panel shown goes first in the viewed pages (once, as IBM's
/// AddToHistory).
fn viewed(v: &mut View, p: PanelRef) {
    if v.viewed.first() == Some(&p) {
        return;
    }
    v.viewed.insert(0, p);
    v.viewed.truncate(VIEWED_MAX);
}

/// Set the window up for its mode.
fn enter(v: &mut View) {
    v.sel = None;
    v.page = None;
    v.ddf.clear();
    crate::render::free_metafiles(&mut v.metafiles);
    // Another panel: the viewports it opened go (all of them for the
    // help window's own panel, as IBM's PnlClearAllViewport; else the
    // dependent ones, PnlClearDependentViewport).
    if !v.footnote {
        close_viewports(v.inst(), v.frame, v.vp.is_some());
    }
    for f in core::mem::take(&mut v.acvps) {
        let inst = v.inst();
        if inst.objcom == f {
            inst.objcom = 0;
        }
        unsafe { WinDestroyWindow(f) };
    }
    // The panel's window style: the heading's, with what the link
    // asking for it gives (IBM's PnlChangeTOCNewStyle).
    let next = v.next_style.take();
    v.style = match v.mode {
        Mode::Panel(p) => next.unwrap_or_else(|| Spec::of(v.inst(), p, None).style),
        _ => STYLE_DEFAULT,
    };
    v.left = 0;
    // The panel's place first: it is laid out for its width.
    place(v);
    match v.mode.clone() {
        Mode::Panel(p) => {
            relayout(v);
            sync_nav(v, p);
        }
        Mode::Contents => fill_contents(v),
        Mode::Index => fill_index(v),
        Mode::Search(q) => fill_search(v, &q),
        Mode::Viewed => fill_viewed(v),
        Mode::Libraries => fill_libraries(v),
    }
    place(v);
    if v.footnote || v.vp.is_some() {
        let t = z(&panel_title(v.inst(), &v.mode));
        let t = if t.len() > 1 { t } else { z(b"Footnote") };
        unsafe { WinSetWindowText(v.frame, t.as_ptr()) };
    } else {
        set_title(v.inst());
    }
    unsafe { WinInvalidateRect(v.panel, core::ptr::null(), 0) };
}

fn panel_title(inst: &Instance, m: &Mode) -> Vec<u8> {
    match m {
        Mode::Panel(p) => inst.libs.get(p.lib).and_then(|l| l.doc().toc(p.toc).ok()).map(|e| e.title).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn back(v: &mut View) {
    if let Some((m, top)) = v.history.pop() {
        v.mode = m;
        enter(v);
        v.top = top;
        clamp(v);
        activate(v);
        open_auto(v);
    } else if v.vp.is_some() {
        // A viewport with nothing to go back to closes.
        unsafe { WinDestroyWindow(v.frame) };
    }
}

/// Esc: back to the previous panel; with nothing to go back to, the
/// window closes.
fn escape(v: &mut View) {
    if v.history.is_empty() && v.vp.is_none() {
        post(v.frame, WM_CLOSE, 0, 0);
    } else {
        back(v);
    }
}

/// The help window's title: the instance's title and what is shown.
pub fn set_title(inst: &mut Instance) {
    let Some(v) = view_of(inst) else { return };
    let mut t: Vec<u8> = Vec::new();
    let what: Vec<u8> = match &v.mode {
        Mode::Panel(p) => {
            let mut s = inst.libs.get(p.lib).and_then(|l| l.doc().toc(p.toc).ok()).map(|e| e.title).unwrap_or_default();
            if inst.show_ids {
                if let Some(r) = inst.libs[p.lib].doc().res_of_panel(p.toc) {
                    s.extend_from_slice(b" (");
                    s.extend_from_slice(&dec(r as u32));
                    s.push(b')');
                }
            }
            s
        }
        Mode::Contents => b"Contents".to_vec(),
        Mode::Index => b"Index".to_vec(),
        Mode::Search(_) => b"Search".to_vec(),
        Mode::Viewed => b"Viewed Pages".to_vec(),
        Mode::Libraries => b"Libraries".to_vec(),
    };
    let title = if inst.title.is_empty() { inst.libs.first().map(|l| l.doc().title().to_vec()).unwrap_or_default() } else { inst.title.clone() };
    if !title.is_empty() {
        t.extend_from_slice(&title);
        if !what.is_empty() {
            t.extend_from_slice(b" - ");
        }
    }
    t.extend_from_slice(&what);
    let t = z(&t);
    unsafe { WinSetWindowText(v.frame, t.as_ptr()) };
}

fn dec(mut n: u32) -> Vec<u8> {
    let mut v = Vec::new();
    loop {
        v.insert(0, b'0' + (n % 10) as u8);
        n /= 10;
        if n == 0 {
            return v;
        }
    }
}

/// Lay the current panel out for the panel window's width.
fn relayout(v: &mut View) {
    let Mode::Panel(p) = v.mode else { return };
    let inst = v.inst();
    let Some(lib) = inst.libs.get(p.lib) else { return };
    let w = window_rect(v.panel).r.max(64);
    let Some(text) = lib.panel(p.toc) else { return };
    let doc: &'static ipf::Doc<'static> = unsafe { &*(text.doc() as *const ipf::Doc<'static>) };
    let Ok(entry) = doc.toc(text.toc) else { return };
    let mut cells: Vec<Vec<Item<'static>>> = entry.cells.iter().filter_map(|&c| doc.cell(c).ok()).map(|c| decode(doc, &c)).collect();
    // The page (and the window's text) is laid out again before the
    // dynamic data it borrows is replaced.
    v.page = None;
    crate::render::free_metafiles(&mut v.metafiles);
    let ddf = &mut v.ddf;
    let (panel, objcom, active) = (v.panel, inst.objcom, inst.app_window());
    expand_ddf(&mut cells, |res| {
        let i = match ddf.iter().position(|d| d.0 == res) {
            Some(i) if ddf[i].2 => i,
            known => {
                let data = query_ddf(panel, if objcom != 0 { objcom } else { active }, res);
                match known {
                    Some(i) => ddf[i] = (res, data, true),
                    None => ddf.push((res, data, true)),
                }
                known.unwrap_or(ddf.len() - 1)
            }
        };
        let b: &[u8] = &ddf[i].1;
        Some(unsafe { core::slice::from_raw_parts(b.as_ptr(), b.len()) })
    });
    let hps = unsafe { WinGetPS(v.panel) };
    let mut g = Gpi::new(hps, crate::render::doc_fonts(doc));
    let keys = keys();
    let page = layout_items(doc, &cells, &Options { width: w, keys: &keys }, &mut g);
    v.line = ipf::layout::Metrics::system(&mut g).height.max(8);
    v.fonts = core::mem::take(&mut g.fonts);
    drop(g);
    unsafe { WinReleasePS(hps) };
    v.page = Some(page);
    // Bitmaps are kept by their offset in the document.
    if !v.text.as_ref().is_some_and(|t| t.same_doc(&text)) {
        v.bitmaps.clear();
    }
    v.text = Some(text);
    v.page_width = w;
    clamp(v);
    set_scroll(v);
}

/// The dynamic data of `:ddf res=` for panel window `panel`, asked of
/// the application (HM_QUERY_DDF_DATA; IBM's PnlGethDDF): its DDF's
/// text, the handle freed.
fn query_ddf(panel: u32, app: u32, res: u16) -> alloc::boxed::Box<[u8]> {
    if app == 0 {
        return alloc::boxed::Box::new([]);
    }
    let h = send(app, crate::HM_QUERY_DDF_DATA, panel, res as u32);
    let Some(d) = crate::ddf::get(h) else {
        post(app, crate::HM_ERROR, crate::HMERR_DDF_INVALID, 0);
        return alloc::boxed::Box::new([]);
    };
    let data = core::mem::take(&mut d.buf).into_boxed_slice();
    crate::ddf::free(h);
    data
}

/// Dynamic data of the panel shown changed (HM_INVALIDATE_DDF_DATA):
/// `ids` (empty: all) are asked for again.
pub fn invalidate_ddf(inst: &mut Instance, ids: &[u16]) {
    let Some(v) = view_of(inst) else { return };
    let mut any = false;
    for d in v.ddf.iter_mut() {
        if ids.is_empty() || ids.contains(&d.0) {
            d.2 = false;
            any = true;
        }
    }
    if any {
        relayout(v);
        unsafe { WinInvalidateRect(v.panel, core::ptr::null(), 0) };
    }
}

/// IPF_KEYS, which `:hide.` text needs.
fn keys() -> Vec<u8> {
    let mut p: *const u8 = core::ptr::null();
    if unsafe { os2::dos::DosScanEnv(b"IPF_KEYS\0".as_ptr(), &mut p) } != 0 {
        return Vec::new();
    }
    unsafe { cstr(p) }.to_vec()
}

fn visible_height(v: &View) -> i32 {
    window_rect(v.panel).t
}

fn clamp(v: &mut View) {
    let total = v.page.as_ref().map_or(0, |p| p.height + v.line);
    let max = (total - visible_height(v)).max(0);
    v.top = v.top.clamp(0, max);
    let wide = v.page.as_ref().map_or(0, |p| p.width);
    v.left = v.left.clamp(0, (wide - window_rect(v.panel).r).max(0));
}

fn set_scroll(v: &View) {
    let total = v.page.as_ref().map_or(0, |p| p.height + v.line);
    let vis = visible_height(v).max(1);
    let line = v.line.max(1);
    let max = ((total - vis).max(0) + line - 1) / line;
    send(v.scroll, SBM_SETSCROLLBAR, (v.top / line) as u32, (max as u32) << 16);
    send(v.scroll, SBM_SETTHUMBSIZE, ((vis / line) as u32) | (((total / line) as u32) << 16), 0);
    // The horizontal scroll bar counts in pels.
    let wide = v.page.as_ref().map_or(0, |p| p.width);
    let vis = window_rect(v.panel).r.max(1);
    send(v.hscroll, SBM_SETSCROLLBAR, v.left as u32, ((wide - vis).max(0) as u32) << 16);
    send(v.hscroll, SBM_SETTHUMBSIZE, (vis as u32 & 0xffff) | ((wide.max(vis) as u32) << 16), 0);
}

fn hscroll_to(v: &mut View, left: i32) {
    let old = v.left;
    v.left = left;
    clamp(v);
    if v.left != old {
        set_scroll(v);
        unsafe { WinInvalidateRect(v.panel, core::ptr::null(), 0) };
    }
}

fn scroll_to(v: &mut View, top: i32) {
    let old = v.top;
    v.top = top;
    clamp(v);
    if v.top != old {
        set_scroll(v);
        unsafe { WinInvalidateRect(v.panel, core::ptr::null(), 0) };
    }
}

// ---- Lists ----

fn list_add(v: &mut View, text: &[u8], p: PanelRef) {
    let t = z(text);
    send(v.list, LM_INSERTITEM, LIT_END, t.as_ptr() as u32);
    v.rows.push(p);
}

fn list_start(v: &mut View) {
    send(v.list, LM_DELETEALL, 0, 0);
    v.rows.clear();
}

/// The contents entries in order: panel and level.
fn contents_entries(inst: &Instance) -> Vec<(PanelRef, u8, Vec<u8>)> {
    let mut out = Vec::new();
    for (lib, l) in inst.libs.iter().enumerate().filter(|(_, l)| !l.extra) {
        let d = l.doc();
        for t in 0..d.header.toc_count {
            let Ok(e) = d.toc(t) else { continue };
            if e.hidden() || e.level() == 0 {
                continue;
            }
            out.push((PanelRef { lib, toc: t }, e.level(), e.title));
        }
        // A help library's contents are its own; books go on.
        if !inst.book {
            break;
        }
    }
    out
}

/// The contents: entries under collapsed ones are left out; an entry with
/// entries under it shows "+" (collapsed) or "-" (as IBM's bitmaps).
fn fill_contents(v: &mut View) {
    list_start(v);
    let all = contents_entries(v.inst());
    let mut hide_below: Option<u8> = None;
    for (i, (p, level, title)) in all.iter().enumerate() {
        if let Some(l) = hide_below {
            if *level > l {
                continue;
            }
            hide_below = None;
        }
        let parent = all.get(i + 1).is_some_and(|n| n.1 > *level);
        let open = v.expanded.as_ref().is_none_or(|e| e.contains(p));
        let mut row = vec![b' '; (*level as usize - 1) * 3];
        row.extend_from_slice(if !parent { b"  " } else if open { b"- " } else { b"+ " });
        row.extend_from_slice(title);
        list_add(v, &row, *p);
        if parent && !open {
            hide_below = Some(*level);
        }
    }
    send(v.list, LM_SELECTITEM, 0, 1);
}

/// Expand or collapse the contents at the selected entry (IBM's
/// TOCExpand1Level, TOCExpandBranch, TOCExpandAll, and the collapses).
fn expand(v: &mut View, cmd: u16) {
    if v.mode != Mode::Contents {
        go(v, Mode::Contents, true);
    }
    let all = contents_entries(v.inst());
    let sel = send(v.list, LM_QUERYSELECTION, LIT_FIRST, 0) as i16;
    let cur = v.rows.get(sel.max(0) as usize).copied();
    let at = cur.and_then(|c| all.iter().position(|e| e.0 == c));
    // The entry and those under it.
    let branch: Vec<PanelRef> = at.map_or_else(Vec::new, |i| {
        let l = all[i].1;
        core::iter::once(all[i].0).chain(all[i + 1..].iter().take_while(|e| e.1 > l).map(|e| e.0)).collect()
    });
    match cmd {
        sv::IDM_EXPANDALL => v.expanded = None,
        sv::IDM_COLLAPSEALL => v.expanded = Some(Vec::new()),
        sv::IDM_EXPAND1 | sv::IDM_EXPANDBRANCH => {
            if let Some(e) = v.expanded.as_mut() {
                let add = if cmd == sv::IDM_EXPAND1 { &branch[..branch.len().min(1)] } else { &branch[..] };
                e.extend(add.iter().filter(|p| !e.contains(p)).copied().collect::<Vec<_>>());
            }
        }
        _ => {
            let e = v.expanded.get_or_insert_with(|| all.iter().map(|e| e.0).collect());
            e.retain(|p| !branch.contains(p));
        }
    }
    fill_contents(v);
    if let Some(i) = cur.and_then(|c| v.rows.iter().position(|&r| r == c)) {
        send(v.list, LM_SELECTITEM, i as u32, 1);
    }
}

fn fill_viewed(v: &mut View) {
    list_start(v);
    let inst = v.inst();
    for p in v.viewed.clone() {
        let title = inst.libs.get(p.lib).and_then(|l| l.doc().toc(p.toc).ok()).map(|e| e.title).unwrap_or_default();
        list_add(v, &title, p);
    }
    send(v.list, LM_SELECTITEM, 0, 1);
}

fn fill_libraries(v: &mut View) {
    send(v.libs, LM_DELETEALL, 0, 0);
    v.lib_dirs = sv::library_dirs(v.inst().book);
    for (i, d) in v.lib_dirs.iter().enumerate() {
        let t = z(d);
        send(v.libs, LM_INSERTITEM, LIT_END, t.as_ptr() as u32);
        if v.marked.contains(d) {
            send(v.libs, LM_SELECTITEM, i as u32, 1);
        }
    }
}

/// The directories selected in the library list.
fn marked_from_list(v: &mut View) {
    let mut out = Vec::new();
    let mut i = LIT_FIRST;
    loop {
        let n = send(v.libs, LM_QUERYSELECTION, i, 0) as i16;
        if n < 0 {
            break;
        }
        if let Some(d) = v.lib_dirs.get(n as usize) {
            out.push(d.clone());
        }
        i = n as u32;
    }
    v.marked = out;
}

/// The help files of the marked directories, opened to be searched.
fn open_marked(v: &mut View) {
    let inst = v.inst();
    for d in v.marked.clone() {
        for f in sv::library_files(&d, inst.book) {
            if inst.libs.iter().any(|l| l.path.eq_ignore_ascii_case(&f)) {
                continue;
            }
            if let Ok(mut l) = crate::library::open(&f, inst.book) {
                l.extra = true;
                inst.libs.push(l);
            }
        }
    }
}

fn fill_index(v: &mut View) {
    list_start(v);
    let inst = v.inst();
    for (lib, l) in inst.libs.iter().enumerate().filter(|(i, l)| Some(*i) != inst.hmhelp && !l.extra) {
        for e in l.doc().index() {
            let mut row = if e.level() == 2 { b"   ".to_vec() } else { Vec::new() };
            row.extend_from_slice(&e.text);
            list_add(v, &row, PanelRef { lib, toc: e.toc });
        }
    }
    send(v.list, LM_SELECTITEM, 0, 1);
}

/// The panels holding every word of `q`.
fn fill_search(v: &mut View, q: &[u8]) {
    list_start(v);
    let words: Vec<&[u8]> = q.split(|&c| c == b' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return;
    }
    // The marked libraries are searched too (IBM's "Marked libraries").
    open_marked(v);
    let inst = v.inst();
    for (lib, l) in inst.libs.iter().enumerate().filter(|(i, _)| Some(*i) != inst.hmhelp) {
        let d = l.doc();
        let mut hits: Option<Vec<u16>> = None;
        for w in &words {
            let found = d.find_word(w).and_then(|n| d.panels_with_word(n)).unwrap_or_default();
            hits = Some(match hits {
                None => found,
                Some(h) => h.into_iter().filter(|t| found.contains(t)).collect(),
            });
        }
        for t in hits.unwrap_or_default() {
            let Ok(e) = d.toc(t) else { continue };
            if e.level() == 0 || e.title.is_empty() {
                continue;
            }
            list_add(v, &e.title, PanelRef { lib, toc: t });
        }
    }
    if !v.rows.is_empty() {
        send(v.list, LM_SELECTITEM, 0, 1);
    }
}

fn open_selected(v: &mut View) {
    let i = send(v.list, LM_QUERYSELECTION, LIT_FIRST, 0);
    if let Some(&p) = v.rows.get(i as usize) {
        // A panel whose heading gives it a window of its own opens in a
        // viewport over the list.
        let inst = v.inst();
        let spec = Spec::of(inst, p, None);
        if spec.own_window(inst) {
            close_viewports(inst, v.frame, false);
            open_viewport(inst, v.frame, p, spec, false);
        } else {
            go(v, Mode::Panel(p), true);
        }
    }
}

/// The panel whose title (else an index entry) matches `topic`, book by
/// book: `VIEW 4OS2+CMDREF COPY` (4OS2's HELP) shows 4OS2's COPY panel
/// ("COPY - Copy files") before CMDREF's, whose title is the topic itself.
pub fn find_topic(inst: &Instance, topic: &[u8]) -> Option<PanelRef> {
    let has = |t: &[u8]| t.len() >= topic.len() && t.windows(topic.len()).any(|w| w.eq_ignore_ascii_case(topic));
    // In a book, a title or index entry that is the topic itself comes
    // first (VIEW CMDREF E: the E panel, not the first title with an "e"
    // in it).
    let same = |t: &[u8]| t.trim_ascii().eq_ignore_ascii_case(topic.trim_ascii());
    for (lib, l) in inst.libs.iter().enumerate() {
        let d = l.doc();
        let title = |m: &dyn Fn(&[u8]) -> bool| (0..d.header.toc_count).find(|&t| d.toc(t).is_ok_and(|e| e.level() > 0 && m(&e.title)));
        let index = |m: &dyn Fn(&[u8]) -> bool| d.index().into_iter().find(|e| m(&e.text)).map(|e| e.toc);
        if let Some(toc) = title(&same).or_else(|| index(&same)).or_else(|| title(&has)).or_else(|| index(&has)) {
            return Some(PanelRef { lib, toc });
        }
    }
    None
}

// ---- The navigation pane (an HTML Help file's tabs) ----

/// Whether the help window shows an HTML Help file (a `.CHM`).
fn html_help(inst: &Instance) -> bool {
    inst.libs.first().is_some_and(|l| l.chm_paths.is_some())
}

/// The pane's tabs: Contents, and Index when the file has one.
fn tabs(v: &View) -> Vec<(Tab, &'static [u8])> {
    let mut t: Vec<(Tab, &'static [u8])> = vec![(Tab::Contents, b"Contents")];
    if v.inst().libs.iter().any(|l| !l.doc().index().is_empty()) {
        t.push((Tab::Index, b"Index"));
    }
    t
}

/// The tabs' rectangles (client coordinates), left to right.
fn tab_rects(v: &View) -> Vec<(Tab, &'static [u8], RectL)> {
    let r = window_rect(v.client);
    let top = r.t;
    let row = BUTTON_ROW;
    let pane_top = (top - row).max(0) + row;
    let mut x = 4;
    let hps = unsafe { WinGetPS(v.client) };
    let out = tabs(v)
        .into_iter()
        .map(|(t, name)| {
            let mut b = [PointL::default(); 5];
            unsafe { GpiQueryTextBox(hps, name.len() as i32, name.as_ptr(), 5, b.as_mut_ptr()) };
            let w = (b[2].x - b[0].x).max(30) + 20;
            let rc = RectL { l: x, b: pane_top - TAB_H, r: x + w, t: pane_top - 2 };
            x += w;
            (t, name, rc)
        })
        .collect();
    unsafe { WinReleasePS(hps) };
    out
}

fn tab_at(v: &View, x: i32, y: i32) -> Option<Tab> {
    if v.nav == 0 || !v.nav_shown {
        return None;
    }
    tab_rects(v).into_iter().find(|(_, _, r)| x >= r.l && x < r.r && y >= r.b && y < r.t).map(|t| t.0)
}

/// The tabs, the chosen one joined to the pane below it.
fn draw_tabs(v: &View, hps: u32) {
    if v.nav == 0 || !v.nav_shown {
        return;
    }
    let line = |a: (i32, i32), b: (i32, i32), c: i32| unsafe {
        GpiSetColor(hps, c);
        GpiMove(hps, &PointL { x: a.0, y: a.1 });
        GpiLine(hps, &PointL { x: b.0, y: b.1 });
    };
    let rects = tab_rects(v);
    let Some(base) = rects.first().map(|r| r.2.b) else { return };
    let pane_r = NAV_W.min(window_rect(v.client).r / 2) - 4;
    for (t, name, r) in &rects {
        let on = *t == v.tab;
        let r = if on { RectL { t: r.t + 2, ..*r } } else { RectL { l: r.l + 2, r: r.r - 2, ..*r } };
        unsafe { WinFillRect(hps, &RectL { b: r.b + 1, ..r }, if on { SYSCLR_WINDOW } else { CLR_PALEGRAY }) };
        line((r.l, r.b), (r.l, r.t - 1), CLR_WHITE);
        line((r.l, r.t - 1), (r.r - 1, r.t - 1), CLR_WHITE);
        line((r.r - 1, r.t - 1), (r.r - 1, r.b), CLR_BLACK);
        unsafe {
            GpiSetColor(hps, SYSCLR_WINDOWTEXT);
            GpiSetBackMix(hps, 2);
            GpiCharStringAt(hps, &PointL { x: r.l + 10, y: r.b + 7 }, name.len() as i32, name.as_ptr());
        }
    }
    // The pane's top edge, broken under the chosen tab.
    let on = rects.iter().find(|r| r.0 == v.tab).map(|r| r.2);
    match on {
        Some(o) => {
            line((4, base), (o.l, base), CLR_WHITE);
            line((o.r - 1, base), (pane_r, base), CLR_WHITE);
        }
        None => line((4, base), (pane_r, base), CLR_WHITE),
    }
}

/// Fill the pane's list for its tab: the contents with the books
/// opened (a book shows "+" closed, "-" open), or the index.
fn fill_nav(v: &mut View) {
    if v.nav == 0 {
        return;
    }
    v.nav_filling = true;
    send(v.nav, LM_DELETEALL, 0, 0);
    v.nav_rows.clear();
    let add = |v: &mut View, row: Vec<u8>, p: PanelRef| {
        let t = z(&row);
        send(v.nav, LM_INSERTITEM, LIT_END, t.as_ptr() as u32);
        v.nav_rows.push(p);
    };
    match v.tab {
        Tab::Contents => {
            let all = contents_entries(v.inst());
            let mut hide_below: Option<u8> = None;
            for (i, (p, level, title)) in all.iter().enumerate() {
                if let Some(l) = hide_below {
                    if *level > l {
                        continue;
                    }
                    hide_below = None;
                }
                let parent = all.get(i + 1).is_some_and(|n| n.1 > *level);
                let open = v.nav_open.contains(p);
                let mut row = vec![b' '; (*level as usize - 1) * 3];
                row.extend_from_slice(if !parent { b"  " } else if open { b"- " } else { b"+ " });
                row.extend_from_slice(title);
                add(v, row, *p);
                if parent && !open {
                    hide_below = Some(*level);
                }
            }
        }
        Tab::Index => {
            let inst = v.inst();
            for (lib, l) in inst.libs.iter().enumerate().filter(|(_, l)| !l.extra) {
                for e in l.doc().index() {
                    let mut row = if e.level() == 2 { b"   ".to_vec() } else { Vec::new() };
                    row.extend_from_slice(&e.text);
                    add(v, row, PanelRef { lib, toc: e.toc });
                }
            }
        }
    }
    if let Mode::Panel(p) = v.mode {
        if let Some(i) = v.nav_rows.iter().position(|&r| r == p) {
            send(v.nav, LM_SELECTITEM, i as u32, 1);
        }
    }
    v.nav_filling = false;
}

/// Whether contents entry `p` has entries under it.
fn is_book(v: &View, p: PanelRef) -> bool {
    let all = contents_entries(v.inst());
    all.iter().position(|e| e.0 == p).is_some_and(|i| all.get(i + 1).is_some_and(|n| n.1 > all[i].1))
}

/// A row of the pane chosen: its topic shows; a book clicked (or
/// entered) opens or closes as well.
fn nav_chosen(v: &mut View, enter: bool) {
    let i = send(v.nav, LM_QUERYSELECTION, LIT_FIRST, 0) as i16;
    let Some(&p) = v.nav_rows.get(i.max(0) as usize) else { return };
    let clicked = unsafe { WinGetKeyState(HWND_DESKTOP, 1) } & 0x8000 != 0;
    if v.tab == Tab::Contents && (clicked || enter) && is_book(v, p) {
        match v.nav_open.iter().position(|&o| o == p) {
            Some(k) => {
                v.nav_open.remove(k);
            }
            None => v.nav_open.push(p),
        }
    }
    if v.mode != Mode::Panel(p) {
        go(v, Mode::Panel(p), true);
    }
    fill_nav(v);
}

/// Show `p` selected in the contents, its books opened.
fn sync_nav(v: &mut View, p: PanelRef) {
    if v.nav == 0 || v.tab != Tab::Contents {
        return;
    }
    let all = contents_entries(v.inst());
    if let Some(i) = all.iter().position(|e| e.0 == p) {
        let mut level = all[i].1;
        for e in all[..i].iter().rev() {
            if e.1 < level {
                if !v.nav_open.contains(&e.0) {
                    v.nav_open.push(e.0);
                }
                level = e.1;
            }
        }
    }
    fill_nav(v);
}

fn show_tab(v: &mut View, t: Tab) {
    if !v.nav_shown {
        set_nav(v, true, true);
    }
    v.tab = t;
    fill_nav(v);
    unsafe {
        WinInvalidateRect(v.client, core::ptr::null(), 0);
        WinSetFocus(HWND_DESKTOP, v.nav);
    }
}

/// Show or hide the pane; `resize` widens (or narrows) the window by
/// it, to the left where there is room, as HTML Help's Show and Hide do.
fn set_nav(v: &mut View, show: bool, resize: bool) {
    if v.nav == 0 || v.nav_shown == show {
        return;
    }
    v.nav_shown = show;
    let t = z(if show { b"~Hide" } else { b"~Show" });
    unsafe { WinSetWindowText(WinWindowFromID(v.client, ID_SHOWHIDE), t.as_ptr()) };
    if resize {
        let mut s = Swp::default();
        unsafe { WinQueryWindowPos(v.frame, &mut s) };
        let sw = sysval(SV_CXSCREEN);
        let (x, cx) = if show {
            let x = (s.x - NAV_W).max(0);
            (x, (s.cx + NAV_W).min(sw - x))
        } else {
            let cx = (s.cx - NAV_W).max(200);
            (s.x + s.cx - cx, cx)
        };
        unsafe { WinSetWindowPos(v.frame, 0, x, s.y, cx, s.cy, SWP_MOVE | SWP_SIZE) };
    }
    // The client's WM_SIZE lays it out; without a resize, here.
    place(v);
    if matches!(v.mode, Mode::Panel(_)) && window_rect(v.panel).r != v.page_width {
        relayout(v);
    }
    unsafe { WinInvalidateRect(v.client, core::ptr::null(), 1) };
}

/// Hide the pane without resizing the window (a caller placing the help
/// window in a narrow strip, as Office does, gets HTML Help's small
/// window: the topic, and Show).
pub fn hide_nav(inst: &mut Instance) {
    if let Some(v) = view_of(inst) {
        set_nav(v, false, false);
    }
}

// ---- Layout of the client ----

fn place(v: &View) {
    let r = window_rect(v.client);
    let (full_w, h) = (r.r, r.t);
    // The navigation pane on the left; the rest is shifted right of it.
    let nx = if v.nav_shown { NAV_W.min(full_w / 2) } else { 0 };
    let w = full_w - nx;
    let sb = sysval(SV_CXVSCROLL).max(12);
    let row = if v.footnote || v.vp.is_some() { 0 } else { BUTTON_ROW };
    let top = (h - row).max(0);
    let panel_mode = matches!(v.mode, Mode::Panel(_));
    let search = matches!(v.mode, Mode::Search(_));
    let libraries = v.mode == Mode::Libraries;
    // The help window's own panel goes where its heading's window data
    // puts it (IBM shows it in a viewport of the help window).
    let (px, py, pw, ph) = match v.mode {
        Mode::Panel(p) if v.vp.is_none() && !v.footnote => {
            let spec = Spec::of(v.inst(), p, None);
            if spec.size.is_some() { spec_rect(&spec, w, top) } else { (0, 0, w, top) }
        }
        _ => (0, 0, w, top),
    };
    // The scroll bars of the panel's window style (scroll=).
    let (vs, hs) = (v.style & 0x20 != 0, v.style & 0x10 != 0);
    let sb = if vs { sb } else { 0 };
    let hb = if hs { sysval(SV_CYHSCROLL).max(12) } else { 0 };
    unsafe {
        let px = px + nx;
        WinSetWindowPos(v.panel, 0, px, row + py + hb, (pw - sb).max(0), (ph - hb).max(0), SWP_MOVE | SWP_SIZE);
        WinSetWindowPos(v.scroll, 0, px + pw - sb, row + py + hb, sb, (ph - hb).max(0), SWP_MOVE | SWP_SIZE);
        WinSetWindowPos(v.hscroll, 0, px, row + py, (pw - sb).max(0), hb, SWP_MOVE | SWP_SIZE);
        if v.nav != 0 {
            WinSetWindowPos(v.nav, 0, 4, row, (nx - 8).max(0), (top - TAB_H).max(0), SWP_MOVE | SWP_SIZE);
            WinShowWindow(v.nav, v.nav_shown as u32);
        }
        WinShowWindow(v.hscroll, (panel_mode && hs) as u32);
        let ltop = if search { (top - ENTRY_ROW).max(0) } else { top };
        WinSetWindowPos(v.list, 0, nx, BUTTON_ROW, w, ltop, SWP_MOVE | SWP_SIZE);
        WinSetWindowPos(v.libs, 0, nx, BUTTON_ROW, w, top, SWP_MOVE | SWP_SIZE);
        WinShowWindow(v.libs, libraries as u32);
        WinSetWindowPos(v.entry, 0, nx + 6, BUTTON_ROW + ltop + 4, (w - 12).max(0), ENTRY_ROW - 8, SWP_MOVE | SWP_SIZE);
        WinShowWindow(v.panel, panel_mode as u32);
        WinShowWindow(v.scroll, (panel_mode && vs) as u32);
        WinShowWindow(v.list, (!panel_mode && !libraries) as u32);
        WinShowWindow(v.entry, search as u32);
        // An HTML Help file's tabs stand for the Contents button, and
        // for Index when it has one; Show/Hide goes first.
        let html = v.nav != 0;
        let index = !v.inst().libs.iter().all(|l| l.doc().index().is_empty());
        let shown = |id: u32| !html || match id {
            ID_CONTENTS => false,
            ID_INDEX => index,
            _ => true,
        };
        let ids: Vec<u32> = html.then_some(ID_SHOWHIDE).into_iter().chain(BUTTONS.iter().map(|b| b.0)).filter(|&id| shown(id)).collect();
        let bw = ((full_w - 6) / ids.len().max(1) as i32 - 6).clamp(40, 100);
        let mut x = 6;
        for (id, _) in BUTTONS {
            WinShowWindow(WinWindowFromID(v.client, id), shown(id) as u32);
        }
        for id in ids {
            WinSetWindowPos(WinWindowFromID(v.client, id), 0, x, 4, bw, BUTTON_ROW - 8, SWP_MOVE | SWP_SIZE);
            x += bw + 6;
        }
        WinEnableWindow(WinWindowFromID(v.client, ID_PREVIOUS), (!v.history.is_empty()) as u32);
    }
}

extern "C" fn client_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    crate::stack::deep(|| client_proc_(h, msg, mp1, mp2))
}

fn client_proc_(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let Some(v) = view(h) else { return unsafe { WinDefWindowProc(h, msg, mp1, mp2) } };
    match msg {
        WM_SIZE => {
            place(v);
            if v.vp.is_none() && !v.footnote {
                place_viewports(v.inst());
            }
            if matches!(v.mode, Mode::Panel(_)) && window_rect(v.panel).r != v.page_width {
                relayout(v);
            } else {
                clamp(v);
                set_scroll(v);
            }
            0
        }
        WM_PAINT => {
            let hps = unsafe { WinBeginPaint(h, 0, core::ptr::null_mut()) };
            let r = window_rect(h);
            unsafe {
                WinFillRect(hps, &r, SYSCLR_HELPBACKGROUND);
                draw_tabs(v, hps);
                WinEndPaint(hps);
            }
            0
        }
        WM_BUTTON1DOWN => {
            let (x, y) = (lo(mp1) as i16 as i32, hi(mp1) as i16 as i32);
            if let Some(t) = tab_at(v, x, y) {
                if t != v.tab {
                    v.tab = t;
                    fill_nav(v);
                    unsafe { WinInvalidateRect(h, core::ptr::null(), 0) };
                }
                unsafe { WinSetFocus(HWND_DESKTOP, v.nav) };
                return 1;
            }
            unsafe { WinDefWindowProc(h, msg, mp1, mp2) }
        }
        WM_ACTIVATE_LATER => {
            activate_now(v);
            0
        }
        // The scroll bar's notifications go to its owner, the client:
        // the panel window scrolls.
        WM_VSCROLL | WM_HSCROLL => send(v.panel, msg, mp1, mp2),
        WM_COMMAND => {
            match lo(mp1) {
                ID_PREVIOUS => back(v),
                ID_SEARCH => {
                    let q = match &v.mode {
                        Mode::Search(q) => q.clone(),
                        _ => Vec::new(),
                    };
                    go(v, Mode::Search(q), true);
                }
                ID_INDEX => go(v, Mode::Index, true),
                ID_CONTENTS if v.nav != 0 => show_tab(v, Tab::Contents),
                ID_CONTENTS => go(v, Mode::Contents, true),
                ID_SHOWHIDE => set_nav(v, !v.nav_shown, true),
                id => menu_command(v, id as u16),
            }
            0
        }
        WM_CONTROL => {
            if lo(mp1) == ID_NAV && !v.nav_filling && (hi(mp1) == LN_SELECT || hi(mp1) == LN_ENTER) {
                nav_chosen(v, hi(mp1) == LN_ENTER);
            } else if lo(mp1) == ID_LIST && hi(mp1) == LN_ENTER {
                open_selected(v);
            } else if lo(mp1) == ID_LIBS && hi(mp1) == LN_SELECT {
                marked_from_list(v);
            }
            0
        }
        // Keys the list and entry field do not use.
        WM_CHAR => {
            if mp1 & KC_KEYUP != 0 || mp1 & KC_VIRTUALKEY == 0 {
                return 0;
            }
            match hi(mp2) {
                VK_ESC => escape(v),
                VK_NEWLINE | VK_ENTER => {
                    if matches!(v.mode, Mode::Search(_)) && unsafe { WinQueryFocus(HWND_DESKTOP) } == v.entry {
                        let mut buf = [0u8; 130];
                        let n = unsafe { WinQueryWindowText(v.entry, 129, buf.as_mut_ptr()) };
                        v.mode = Mode::Search(buf[..n.max(0) as usize].to_vec());
                        enter(v);
                        unsafe { WinSetFocus(HWND_DESKTOP, if v.rows.is_empty() { v.entry } else { v.list }) };
                    } else if !matches!(v.mode, Mode::Panel(_)) {
                        open_selected(v);
                    }
                }
                _ => return 0,
            }
            1
        }
        WM_CLOSE => {
            let inst = v.inst();
            if v.footnote {
                close_footnote(inst);
                return 0;
            }
            if v.vp.is_some() {
                unsafe { WinDestroyWindow(v.frame) };
                return 0;
            }
            let book = inst.book;
            close(inst);
            if inst.owner != 0 {
                post(inst.owner, crate::HM_BOOK_CLOSED, inst.hwnd, 0);
            } else if book {
                post(inst.hwnd, WM_QUIT, 0, 0);
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                WinSetWindowULong(h, QWL_USER, 0);
                WinSetWindowULong(v.panel, QWL_USER, 0);
                let inst = v.inst();
                if inst.frame == v.frame {
                    inst.frame = 0;
                }
                if inst.footnote == v.frame {
                    inst.footnote = 0;
                }
                inst.viewports.retain(|&f| f != v.frame);
                crate::render::free_metafiles(&mut v.metafiles);
                drop(alloc::boxed::Box::from_raw(v as *mut View));
            }
            0
        }
        _ => unsafe { WinDefWindowProc(h, msg, mp1, mp2) },
    }
}

/// A command of the menu bar (IBM's ids, services.rs).
fn menu_command(v: &mut View, id: u16) {
    let inst = v.inst();
    match id {
        sv::IDM_SEARCH => {
            let q = match &v.mode {
                Mode::Search(q) => q.clone(),
                _ => Vec::new(),
            };
            go(v, Mode::Search(q), true);
        }
        sv::IDM_BOOKMARK if inst.book => bookmarks(v),
        sv::IDM_PRINT => print(v),
        sv::IDM_EXIT => {
            post(v.frame, WM_CLOSE, 0, 0);
        }
        sv::IDM_NEWWINDOW => {
            if let Mode::Panel(p) = v.mode {
                open_viewport(inst, v.frame, p, Spec { viewport: true, ..Spec::default() }, false);
            }
        }
        sv::IDM_COPY | sv::IDM_COPYFILE | sv::IDM_APPENDFILE => {
            let Some(page) = &v.page else { return };
            let text = sv::page_text(page, crate::render::char_size().0);
            match id {
                sv::IDM_COPY => sv::copy_to_clipboard(inst.hab, &text),
                _ => sv::copy_to_file(&text, id == sv::IDM_APPENDFILE),
            };
        }
        sv::IDM_EXPAND1 | sv::IDM_EXPANDBRANCH | sv::IDM_EXPANDALL | sv::IDM_COLLAPSEBRANCH | sv::IDM_COLLAPSEALL => expand(v, id),
        sv::IDM_CONTENTS => go(v, Mode::Contents, true),
        sv::IDM_INDEX => go(v, Mode::Index, true),
        sv::IDM_VIEWED => go(v, Mode::Viewed, true),
        sv::IDM_LIBRARIES => go(v, Mode::Libraries, true),
        sv::IDM_PREVIOUS => back(v),
        sv::IDM_USINGHELP => {
            inst.help_for_help();
        }
        sv::IDM_GENERALHELP => {
            send(inst.hwnd, crate::HM_EXT_HELP, 0, 0);
        }
        sv::IDM_KEYSHELP | sv::IDM_BOOKKEYSHELP => {
            send(inst.hwnd, crate::HM_KEYS_HELP, 0, 0);
        }
        sv::IDM_HELPINDEX => go(v, Mode::Index, true),
        sv::IDM_PRODUCTINFO => unsafe {
            WinMessageBox(HWND_DESKTOP, v.frame, b"Information Presentation Facility\n\nrs2's help manager and book viewer.\0".as_ptr(), b"Product Information\0".as_ptr(), 0, 0x4000);
        },
        _ => {}
    }
}

/// Services' Print: this section (the page as shown), all the
/// library's sections, or its contents, on the default printer.
fn print(v: &mut View) {
    let inst = v.inst();
    let Some((queue, descr)) = crate::print::default_printer() else { return };
    let section = match (&v.mode, &v.page) {
        (Mode::Panel(_), Some(page)) => Some((panel_title(inst, &v.mode), sv::page_text(page, crate::render::char_size().0))),
        _ => None,
    };
    let what = crate::print::ask(v.frame, section.is_some(), if descr.is_empty() { &queue } else { &descr });
    let lib = match v.mode {
        Mode::Panel(p) => p.lib,
        _ => 0,
    };
    let Some(l) = inst.libs.get(lib) else { return };
    let doc = l.doc();
    let count = doc.header.toc_count;
    let mut sections: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    match what {
        crate::print::WHAT_THIS => sections.extend(section),
        crate::print::WHAT_ALL => {
            for t in 0..count {
                if let (Ok(e), Some(p)) = (doc.toc(t), l.panel(t)) {
                    sections.push((e.title.clone(), ipf::text::plain(p.doc(), p.toc)));
                }
            }
        }
        crate::print::WHAT_CONTENTS => {
            let mut text = Vec::new();
            for t in 0..count {
                if let Ok(e) = doc.toc(t)
                    && !e.hidden()
                {
                    text.extend(core::iter::repeat_n(b' ', 4 * e.level().saturating_sub(1) as usize));
                    text.extend_from_slice(&e.title);
                    text.extend_from_slice(b"\r\n");
                }
            }
            sections.push((b"Contents".to_vec(), text));
        }
        _ => return,
    }
    let name = if doc.title().is_empty() { b"Help".to_vec() } else { doc.title().to_vec() };
    if !crate::print::print(&queue, &name, &sections) {
        unsafe { WinMessageBox(HWND_DESKTOP, v.frame, b"The help could not be printed.\0".as_ptr(), b"Print\0".as_ptr(), 0, 0x4000 | 0x0040) };
    }
}

/// Services' Bookmark (books): the dialog, then the panel it asks for;
/// the marks are kept with the books.
fn bookmarks(v: &mut View) {
    let inst = v.inst();
    let current = match v.mode {
        Mode::Panel(p) => Some((p.lib, p.toc, panel_title(inst, &v.mode))),
        _ => None,
    };
    let mut d = sv::BookmarkDlg::new(&mut inst.marks, current);
    sv::bookmark_dialog(v.frame, &mut d);
    let view = d.view;
    for (i, l) in inst.libs.iter().enumerate().filter(|(_, l)| !l.extra) {
        let mine: Vec<sv::Mark> = inst.marks.iter().filter(|m| m.0 == i).map(|m| m.1.clone()).collect();
        sv::save_marks(&l.path, &mine);
    }
    if let Some((lib, toc)) = view {
        go(v, Mode::Panel(PanelRef { lib, toc }), true);
    }
}

// ---- The panel window ----

extern "C" fn panel_proc(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    crate::stack::deep(|| panel_proc_(h, msg, mp1, mp2))
}

fn panel_proc_(h: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let Some(v) = view(h) else { return unsafe { WinDefWindowProc(h, msg, mp1, mp2) } };
    match msg {
        // Help manager messages sent to a panel window (as application-
        // controlled viewports do) go to the help instance.
        0x220..=0x24f => send(v.inst().hwnd, msg, mp1, mp2),
        WM_PAINT => {
            let hps = unsafe { WinBeginPaint(h, 0, core::ptr::null_mut()) };
            let r = window_rect(h);
            unsafe { WinFillRect(hps, &r, SYSCLR_HELPBACKGROUND) };
            if let (Some(page), Some(text), Mode::Panel(p)) = (&v.page, &v.text, &v.mode) {
                let doc = text.doc();
                let mut d = Draw {
                    hps,
                    g: Gpi::new(hps, v.fonts.clone()),
                    page,
                    top: v.top,
                    w: r.r,
                    h: r.t,
                    sel: v.sel,
                    data: doc.data(),
                    image_start: doc.header.image_start,
                    lib: p.lib,
                    bitmaps: &mut v.bitmaps,
                    metafiles: &mut v.metafiles,
                    left: v.left,
                };
                d.draw();
            }
            draw_rules(hps, v.style, &r);
            unsafe { WinEndPaint(hps) };
            0
        }
        WM_VSCROLL => {
            let line = v.line;
            let page = (visible_height(v) - line).max(line);
            let top = match hi(mp2) {
                SB_LINEUP => v.top - line,
                SB_LINEDOWN => v.top + line,
                SB_PAGEUP => v.top - page,
                SB_PAGEDOWN => v.top + page,
                SB_SLIDERTRACK | SB_SLIDERPOSITION => lo(mp2) as i32 * line,
                _ => return 0,
            };
            scroll_to(v, top);
            0
        }
        WM_HSCROLL => {
            let step = v.line;
            let page = (window_rect(h).r - step).max(step);
            let left = match hi(mp2) {
                SB_LINEUP => v.left - step,
                SB_LINEDOWN => v.left + step,
                SB_PAGEUP => v.left - page,
                SB_PAGEDOWN => v.left + page,
                SB_SLIDERTRACK | SB_SLIDERPOSITION => lo(mp2) as i32,
                _ => return 0,
            };
            hscroll_to(v, left);
            0
        }
        WM_BUTTON1DOWN => {
            unsafe { WinSetFocus(HWND_DESKTOP, h) };
            let (x, y) = (lo(mp1) as i16 as i32, hi(mp1) as i16 as i32);
            let py = visible_height(v) - y + v.top;
            if let Some(hit) = v.page.as_ref().and_then(|p| p.hit(x + v.left, py)) {
                follow(v, hit);
            }
            1
        }
        WM_CHAR => {
            if mp1 & KC_KEYUP != 0 {
                return 1;
            }
            if mp1 & KC_VIRTUALKEY == 0 {
                return unsafe { WinDefWindowProc(h, msg, mp1, mp2) };
            }
            let line = v.line;
            let page = (visible_height(v) - line).max(line);
            match hi(mp2) {
                VK_UP => scroll_to(v, v.top - line),
                VK_DOWN => scroll_to(v, v.top + line),
                VK_PAGEUP => scroll_to(v, v.top - page),
                VK_PAGEDOWN => scroll_to(v, v.top + page),
                VK_HOME => scroll_to(v, 0),
                VK_END => scroll_to(v, i32::MAX / 2),
                VK_LEFT => hscroll_to(v, v.left - line),
                VK_RIGHT => hscroll_to(v, v.left + line),
                VK_TAB => select_link(v, 1),
                VK_BACKTAB => select_link(v, -1),
                VK_NEWLINE | VK_ENTER => {
                    if let Some(l) = v.sel {
                        follow(v, Hit::Link(l));
                    }
                }
                VK_ESC | VK_BACKSPACE if v.footnote => close_footnote(v.inst()),
                VK_ESC => escape(v),
                VK_BACKSPACE => back(v),
                _ => return unsafe { WinDefWindowProc(h, msg, mp1, mp2) },
            }
            1
        }
        _ => unsafe { WinDefWindowProc(h, msg, mp1, mp2) },
    }
}

/// Select the next (`d` 1) or previous (-1) link, scrolling it into view.
fn select_link(v: &mut View, d: i32) {
    let Some(page) = &v.page else { return };
    // Links that show (words or bitmaps), in page order.
    let mut order: Vec<u16> = Vec::new();
    for r in &page.runs {
        if let Some(l) = r.link {
            if !order.contains(&l) {
                order.push(l);
            }
        }
    }
    if order.is_empty() {
        return;
    }
    let i = v.sel.and_then(|s| order.iter().position(|&l| l == s));
    let n = order.len() as i32;
    let next = match i {
        None => if d > 0 { 0 } else { n - 1 },
        Some(i) => (i as i32 + d).rem_euclid(n),
    };
    let l = order[next as usize];
    v.sel = Some(l);
    if let Some(&(_, t, _, b)) = page.link_boxes(l).first() {
        let vis = visible_height(v);
        if t < v.top {
            scroll_to(v, t - v.line);
        } else if b > v.top + vis {
            scroll_to(v, b - vis + v.line);
        }
    }
    unsafe { WinInvalidateRect(v.panel, core::ptr::null(), 0) };
}

/// Open a link's panel: footnotes (and panels without a contents entry)
/// in the footnote window; panels with a window of their own (the link's
/// data or the panel's TOC entry: origin, size, group) in a viewport;
/// others in the window of the link.
fn open(v: &mut View, p: PanelRef, footnote: bool, data: Option<LinkData>) {
    let inst = v.inst();
    let level0 = inst.libs.get(p.lib).and_then(|l| l.doc().toc(p.toc).ok()).is_some_and(|e| e.level() == 0);
    let spec = Spec::of(inst, p, data);
    if footnote || level0 {
        show_footnote(inst, p);
    } else if spec.own_window(inst) {
        open_viewport(inst, v.frame, p, spec, false);
    } else if v.footnote {
        show_panel(inst, p, true);
        close_footnote(inst);
    } else if let Some(vp) = v.vp.as_ref().filter(|_| frame_flags(spec.style) != v.fcf) {
        // Another panel in a viewport, with other frame controls: a
        // new frame in its place (IBM changes the frame's controls,
        // PnlUpdateFrameControls).
        let s = Spec { style: spec.style, viewport: true, group: vp.group, dependent: vp.dependent, ..vp.spec };
        let (parent, frame) = (vp.parent, v.frame);
        unsafe { WinDestroyWindow(frame) };
        open_viewport(inst, parent, p, s, false);
    } else {
        v.next_style = Some(spec.style);
        go(v, Mode::Panel(p), true);
    }
}

/// Follow a link of the page.
fn follow(v: &mut View, hit: Hit) {
    let (Some(page), Mode::Panel(cur)) = (&v.page, v.mode.clone()) else { return };
    let target = match hit {
        Hit::Link(l) => page.links.get(l as usize).map(|l| (l.target.clone(), l.data)),
        Hit::Area(a) => page.areas.get(a).map(|(_, a)| (a.target.clone(), a.data)),
    };
    let Some((target, data)) = target else { return };
    let inst = v.inst();
    match target {
        Target::Panel(t) => open(v, PanelRef { lib: cur.lib, toc: t }, false, data),
        Target::Footnote(t) => open(v, PanelRef { lib: cur.lib, toc: t }, true, None),
        Target::Res(r) => {
            let p = inst.libs[cur.lib].doc().panel_by_res(r).map(|toc| PanelRef { lib: cur.lib, toc }).or_else(|| inst.panel_by_res(r));
            if let Some(p) = p {
                open(v, p, false, data);
            }
        }
        Target::Name(n) => {
            let p = inst.libs[cur.lib].doc().panel_by_name(n).map(|toc| PanelRef { lib: cur.lib, toc }).or_else(|| inst.panel_by_name(n));
            if let Some(p) = p {
                open(v, p, false, data);
            }
        }
        Target::Inform(r) => {
            if inst.app_window() != 0 {
                post(inst.app_window(), HM_INFORM, r as u32, 0);
            }
        }
        Target::Launch(cmd) => launch(cmd),
        Target::External { db, id } => {
            let dbs = inst.libs[cur.lib].doc().databases();
            let Some(name) = dbs.get(db as usize) else { return };
            let base = name.rsplit(|&c| c == b'\\' || c == b':').next().unwrap_or(name);
            let Some(lib) = inst.libs.iter().position(|l| l.path.rsplit(|&c| c == b'\\').next().is_some_and(|p| p.eq_ignore_ascii_case(base))) else {
                return;
            };
            let d = inst.libs[lib].doc();
            let toc = if !id.is_empty() && id.iter().all(|c| c.is_ascii_digit()) {
                let n = id.iter().fold(0u32, |a, &c| a * 10 + (c - b'0') as u32);
                d.panel_by_res(n as u16)
            } else {
                d.panel_by_name(id)
            };
            if let Some(toc) = toc {
                open(v, PanelRef { lib, toc }, false, data);
            }
        }
    }
}

/// Start "program parameters" (`:link reftype=launch`).
fn launch(cmd: &[u8]) {
    let cmd = cmd.split(|&c| c == 0).next().unwrap_or(cmd);
    let mut parts = cmd.splitn(2, |&c| c == b' ');
    let prog = parts.next().unwrap_or(b"");
    let args = parts.next().unwrap_or(b"");
    if prog.is_empty() {
        return;
    }
    let mut name = prog.to_vec();
    if !name.contains(&b'.') {
        name.extend_from_slice(b".EXE");
    }
    let mut full = [0u8; 260];
    let n = z(&name);
    let path = if unsafe { DosSearchPath(2 | 1, b"PATH\0".as_ptr(), n.as_ptr(), full.as_mut_ptr(), 260) } == 0 {
        unsafe { cstr(full.as_ptr()) }.to_vec()
    } else {
        name.clone()
    };
    let mut a = path.clone();
    a.push(0);
    a.extend_from_slice(args);
    a.extend_from_slice(b"\0\0");
    let p = z(&path);
    let mut res = os2::dos::ResultCodes { code_terminate: 0, code_result: 0 };
    // EXEC_ASYNC.
    unsafe { os2::dos::DosExecPgm(core::ptr::null_mut(), 0, 1, a.as_ptr(), core::ptr::null(), &mut res, p.as_ptr()) };
}

// ---- Viewports: panels in windows of their own ----

/// Where a viewport goes and what it is: from the link's data, else the
/// panel's TOC entry (`units, x, y` each; IBM's PnlGetExtLnkData).
#[derive(Clone, Copy, Default)]
struct Spec {
    origin: Option<(u8, u16, u16)>,
    size: Option<(u8, u16, u16)>,
    group: Option<u16>,
    /// The link asks for a window of its own (0x80) or is `auto`.
    viewport: bool,
    dependent: bool,
    /// The window style word.
    style: u16,
}

/// A panel's window style when its heading has none: a title bar with
/// its system menu and buttons, both scroll bars and a sizing border.
pub const STYLE_DEFAULT: u16 = 0x0738;

/// A link's window style over its panel's (IBM's PnlMergeViewportStyle):
/// the controls the link gives (0x1000 rules, 0x2000 scroll bars, 0x4000
/// title bar) replace the panel's.
fn merge_style(panel: u16, link: u16) -> u16 {
    let mut s = panel;
    if link & 0x1000 != 0 {
        s &= 0xfff0;
    }
    if link & 0x2000 != 0 {
        s &= 0xffcf;
    }
    if link & 0x4000 != 0 {
        s &= 0xf8ff;
    }
    s | link
}

/// The frame creation flags of a viewport of window style `style` (IBM's
/// PnlGetViewportStyle): 0x100 title bar, 0x200 system menu, 0x400
/// minimize and maximize buttons, 0x04 border, 0x08 sizing border. The
/// scroll bars (0x10 horizontal, 0x20 vertical) are the client's.
fn frame_flags(style: u16) -> u32 {
    let mut f = FCF_NOBYTEALIGN;
    for (bit, fcf) in [(0x100, FCF_TITLEBAR), (0x200, FCF_SYSMENU), (0x400, FCF_MINBUTTON | FCF_MAXBUTTON), (0x04, FCF_BORDER), (0x08, FCF_SIZEBORDER)] {
        if style & bit != 0 {
            f |= fcf;
        }
    }
    // The sizing border wins (IBM's sets the low byte to it).
    if f & FCF_SIZEBORDER != 0 {
        f &= !FCF_BORDER;
    }
    f
}

/// Rules along the panel window's edges (window style bits 0x02 left and
/// right, 0x01 top and bottom; none beside a scroll bar or below a title
/// bar), as IBM's PnlDrawViewportRules.
fn draw_rules(hps: u32, style: u16, r: &RectL) {
    if style & 3 == 0 {
        return;
    }
    let line = |a: PointL, b: PointL| unsafe {
        GpiMove(hps, &a);
        GpiLine(hps, &b);
    };
    unsafe { GpiSetColor(hps, SYSCLR_WINDOWFRAME) };
    if style & 2 != 0 {
        line(PointL { x: r.l, y: r.b }, PointL { x: r.l, y: r.t });
        if style & 0x20 == 0 {
            line(PointL { x: r.r - 1, y: r.b }, PointL { x: r.r - 1, y: r.t });
        }
    }
    if style & 1 != 0 {
        if style & 0x100 == 0 {
            line(PointL { x: r.l, y: r.t - 1 }, PointL { x: r.r, y: r.t - 1 });
        }
        if style & 0x10 == 0 {
            line(PointL { x: r.l, y: r.b }, PointL { x: r.r, y: r.b });
        }
    }
}

impl Spec {
    fn of(inst: &Instance, p: PanelRef, data: Option<LinkData>) -> Spec {
        let e = inst.libs.get(p.lib).and_then(|l| l.doc().toc(p.toc).ok()).unwrap_or_default();
        let c = |w: ipf::WinCoord| (w.units, w.x, w.y);
        let d = data.unwrap_or_default();
        Spec {
            origin: d.origin.or(e.origin.map(c)),
            size: d.size.or(e.size.map(c)),
            group: d.group.or(e.group),
            viewport: d.flags & 0xc0 != 0,
            dependent: d.flags & 0x200 != 0,
            style: merge_style(e.style.unwrap_or(STYLE_DEFAULT), d.style.unwrap_or(0)),
        }
    }

    /// Does the panel open in a viewport? It has a size (a place alone
    /// keeps the window's size: the whole help window), its group's
    /// viewport is open, or the link asks for one.
    fn own_window(&self, inst: &Instance) -> bool {
        self.viewport || self.size.is_some_and(|s| s.1 != 0xffff || s.2 != 0xffff) || self.group.is_some_and(|g| find_group(inst, g).is_some())
    }
}

/// One coordinate of a viewport in pixels (IBM's PnlConvertCord): `v` in
/// `units`; `extent` the window's width or height, `size` the
/// viewport's (for origins), `unit` the character size.
fn coord(units: u8, v: u16, extent: i32, size: i32, unit: i32, is_size: bool) -> i32 {
    let v = v as i32;
    match units & 0xf {
        0 => v * unit,
        1 => (extent * v + 50) / 100,
        2 => v,
        // Points, at 96 dpi.
        3 => v * 96 / 72,
        4 if !is_size => match v {
            2 | 4 => extent - size.min(extent),
            0x10 => (extent - size.min(extent)) / 2,
            _ => 0,
        },
        _ => extent,
    }
}

/// The viewport's rectangle (x, y, cx, cy) in an area of `w` by `h`
/// (IBM's PnlConvertUnit and PnlCalcViewPortSize; a missing or 0xFFFF
/// value is the area's).
fn spec_rect(spec: &Spec, w: i32, h: i32) -> (i32, i32, i32, i32) {
    let font = crate::render::char_size();
    let (cw, ch) = (font.0.max(1), font.1.max(1));
    let size = spec.size.unwrap_or((2, 0xffff, 0xffff));
    let origin = spec.origin.unwrap_or((2, 0xffff, 0xffff));
    let cx = if size.1 == 0xffff { w } else { coord(size.0 >> 4, size.1, w, 0, cw, true) }.clamp(16, w.max(16));
    let cy = if size.2 == 0xffff { h } else { coord(size.0, size.2, h, 0, ch, true) }.clamp(16, h.max(16));
    let x = if origin.1 == 0xffff { 0 } else { coord(origin.0 >> 4, origin.1, w, cx, cw, false) };
    let y = if origin.2 == 0xffff { 0 } else { coord(origin.0, origin.2, h, cy, ch, false) };
    let x = if x + cx > w { (w - cx).max(0) } else { x.max(0) };
    let y = if y + cy > h { (h - cy).max(0) } else { y.max(0) };
    (x, y, cx, cy)
}

/// HM_QUERY: a window of the help manager (HMQW_*).
pub fn query(inst: &Instance, what: u16, lo: u16, mp2: u32) -> u32 {
    let _ = mp2;
    match what {
        1 | 3 => inst.frame,
        5 | 7 => inst.viewports.iter().copied().find(|&f| {
            vp_view(f).is_some_and(|v| matches!(v.mode, Mode::Panel(p) if inst.libs.get(p.lib).and_then(|l| l.doc().res_of_panel(p.toc)) == Some(lo)))
        }).unwrap_or(0),
        8 => inst.objcom,
        9 => inst.hwnd,
        10 => {
            let f = unsafe { WinQueryFocus(HWND_DESKTOP) };
            inst.viewports.iter().copied().find(|&v| is_inside(f, v)).unwrap_or(inst.frame)
        }
        0xf1 => find_group(inst, lo).unwrap_or(0),
        _ => 0,
    }
}

/// The viewport showing group `g`.
fn find_group(inst: &Instance, g: u16) -> Option<u32> {
    inst.viewports.iter().copied().find(|&f| vp_view(f).is_some_and(|v| v.vp.as_ref().is_some_and(|p| p.group == Some(g))))
}

fn vp_view(frame: u32) -> Option<&'static mut View> {
    view(unsafe { WinWindowFromID(frame, FID_CLIENT) })
}

/// The help window's area for viewports (its client above the buttons).
fn vp_area(inst: &Instance) -> (i32, i32) {
    let Some(m) = view_of(inst) else { return (0, 0) };
    let r = window_rect(m.client);
    (r.r, (r.t - BUTTON_ROW).max(0))
}

/// Show panel `p` in a viewport of the help window: its group's, or a
/// new one placed by `spec`; `from` is the frame it is opened from.
fn open_viewport(inst: &mut Instance, from: u32, p: PanelRef, spec: Spec, auto: bool) {
    let main = ensure(inst);
    let parent = main.client;
    let v = match spec.group.and_then(|g| find_group(inst, g)).and_then(vp_view) {
        // The group's viewport, unless its frame controls differ.
        Some(v) if v.fcf == frame_flags(spec.style) => v,
        old => {
            if let Some(o) = old {
                unsafe { WinDestroyWindow(o.frame) };
            }
            let v = make(inst, false, parent, spec.style);
            inst.viewports.push(v.frame);
            v
        }
    };
    v.next_style = Some(spec.style);
    v.vp = Some(Viewport { group: spec.group, parent: from, dependent: spec.dependent || auto, spec });
    let (w, h) = vp_area(inst);
    let (x, y, cx, cy) = spec_rect(&spec, w, h);
    unsafe { WinSetWindowPos(v.frame, HWND_TOP, x, y + BUTTON_ROW, cx, cy, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ZORDER) };
    v.history.clear();
    v.mode = Mode::Panel(p);
    v.top = 0;
    enter(v);
    if !auto {
        activate(v);
    }
    open_auto(v);
}

/// Viewports follow the help window's size (IBM's
/// SetChildViewportPosition).
fn place_viewports(inst: &mut Instance) {
    let (w, h) = vp_area(inst);
    for &f in inst.viewports.clone().iter() {
        if let Some(v) = vp_view(f) {
            let Some(vp) = &v.vp else { continue };
            let (x, y, cx, cy) = spec_rect(&vp.spec, w, h);
            unsafe { WinSetWindowPos(f, 0, x, y + BUTTON_ROW, cx, cy, SWP_SIZE | SWP_MOVE) };
        }
    }
}

/// Close the viewports opened from `frame` (only the dependent ones if
/// `dependent`), and theirs.
fn close_viewports(inst: &mut Instance, frame: u32, dependent: bool) {
    let main = inst.frame == frame;
    for f in inst.viewports.clone() {
        let Some(v) = vp_view(f) else { continue };
        let Some(vp) = &v.vp else { continue };
        if (main || vp.parent == frame) && (!dependent || vp.dependent) {
            unsafe { WinDestroyWindow(f) };
        }
    }
}

/// The page's automatic links (`auto`): panels open in viewports, inform
/// links tell the application, launch links start their program (IBM's
/// PnlOpenAutoViewports).
fn open_auto(v: &mut View) {
    start_acvps(v);
    let (Some(page), Mode::Panel(cur)) = (&v.page, v.mode.clone()) else { return };
    let autos: Vec<(Target<'static>, Option<LinkData>)> = page.auto.iter().map(|l| (l.target.clone(), l.data)).collect();
    let inst = v.inst();
    let from = v.frame;
    for (t, data) in autos {
        let p = match t {
            Target::Panel(t) | Target::Footnote(t) => Some(PanelRef { lib: cur.lib, toc: t }),
            Target::Res(r) => inst.libs[cur.lib].doc().panel_by_res(r).map(|toc| PanelRef { lib: cur.lib, toc }),
            Target::Name(n) => inst.libs[cur.lib].doc().panel_by_name(n).map(|toc| PanelRef { lib: cur.lib, toc }),
            Target::Inform(r) => {
                if inst.app_window() != 0 {
                    post(inst.app_window(), HM_INFORM, r as u32, from);
                }
                None
            }
            Target::Launch(cmd) => {
                launch(cmd);
                None
            }
            Target::External { .. } => None,
        };
        if let Some(p) = p {
            let mut spec = Spec::of(inst, p, data);
            spec.viewport = true;
            open_viewport(inst, from, p, spec, true);
        }
    }
}

/// A viewport's settings.
struct Viewport {
    group: Option<u16>,
    /// The frame it was opened from.
    parent: u32,
    dependent: bool,
    spec: Spec,
}

/// ACVP: what an application-controlled viewport's procedure gets.
#[repr(C)]
struct Acvp {
    cb: u32,
    hab: u32,
    hmq: u32,
    objid: u32,
    parent: u32,
    owner: u32,
    /// The procedure's frame window.
    acvp: u32,
}

/// Start the page's application-controlled viewports (IBM's
/// MscStartObject): load the DLL, call `name(PACVP, objectinfo)`, which
/// makes a frame in the panel window, and place that frame.
fn start_acvps(v: &mut View) {
    let Some(page) = &v.page else { return };
    let list: Vec<ipf::text::AcViewport<'static>> = page.acvps.clone();
    let inst = v.inst();
    for a in list {
        let mut hmod = 0u32;
        let dll = z(a.dll);
        if a.dll.is_empty() || unsafe { os2::dos::DosLoadModule(core::ptr::null_mut(), 0, dll.as_ptr(), &mut hmod) } != 0 {
            post(inst.app_window(), crate::HM_ERROR, crate::HMERR_LOAD_DLL, 0);
            continue;
        }
        let name = z(a.name);
        let mut pfn = 0usize;
        if unsafe { os2::dos::DosQueryProcAddr(hmod, 0, name.as_ptr(), &mut pfn) } != 0 || pfn == 0 {
            post(inst.app_window(), crate::HM_ERROR, crate::HMERR_LOAD_DLL, 0);
            continue;
        }
        let mut acvp = Acvp {
            cb: core::mem::size_of::<Acvp>() as u32,
            hab: inst.hab,
            hmq: unsafe { WinQueryWindowULong(v.frame, QWL_HMQ) },
            objid: a.objid as u32,
            parent: v.panel,
            owner: v.panel,
            acvp: 0,
        };
        let info = z(a.info);
        let f: extern "C" fn(*mut Acvp, *const u8) -> u32 = unsafe { core::mem::transmute(pfn) };
        f(&mut acvp, info.as_ptr());
        if acvp.acvp == 0 {
            continue;
        }
        let d = a.data.unwrap_or_default();
        let spec = Spec { origin: d.origin, size: d.size, ..Spec::default() };
        let r = window_rect(v.panel);
        let (x, y, cx, cy) = spec_rect(&spec, r.r, r.t);
        unsafe { WinSetWindowPos(acvp.acvp, HWND_TOP, x, y, cx, cy, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ZORDER) };
        v.acvps.push(acvp.acvp);
    }
}
