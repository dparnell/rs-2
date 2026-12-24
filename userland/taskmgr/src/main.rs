//! TASKMGR.EXE: the Task Manager, rs2's own (OS/2 has none; it is like
//! Windows'). Three pages: Applications (the window list, with each
//! program's processor and memory use), Processes (every process, the
//! kernel's threads as one) and Performance (graphs). A list's columns
//! sort by a click on their title. Programs can be switched to, asked to
//! close, ended, given another priority and looked into (details.rs), and
//! new ones started.
//!
//! The numbers come from the kernel (Rs2QueryProcessInfo, data.rs) once a
//! second unless set otherwise. Position, page, sorting, column widths and
//! speed are kept in OS2.INI (application `TASKMGR`).
//!
//! `TASKMGR /SELFTEST` checks the numbers and prints PASS/FAIL lines and
//! "taskmgr selftest done: N failure(s)".

#![no_std]
#![no_main]

extern crate alloc;

mod data;
mod details;
mod graphs;
mod list;
mod selftest;

use alloc::vec::Vec;

use pmkit::gpi;
use pmkit::help::{Help, HelpWindow};
use pmkit::*;

use data::{Process, Sample};
use list::{col, Cell, Colors, Hit, List, Row};

os2::entry!(main);

const IDM_FILE: u16 = 100;
const IDM_RUN: u16 = 101;
const IDM_EXIT: u16 = 102;
const IDM_VIEW: u16 = 200;
/// The pages' commands: IDM_PAGE + page.
const IDM_PAGE: u16 = 201;
const IDM_REFRESH: u16 = 210;
const IDM_SPEED: u16 = 220;
const IDM_PROCESS: u16 = 300;
const IDM_SWITCH: u16 = 301;
const IDM_CLOSE: u16 = 302;
const IDM_GOTO: u16 = 303;
const IDM_END: u16 = 304;
const IDM_DETAILS: u16 = 305;
/// IDM_PRIORITY + class sets it.
const IDM_PRIORITY: u16 = 310;
const IDM_HELP: u16 = 400;
const IDM_HELPINDEX: u16 = 401;
const IDM_GENERALHELP: u16 = 402;
const IDM_USINGHELP: u16 = 403;
const IDM_KEYSHELP: u16 = 404;
const IDM_PRODUCT: u16 = 405;

pub const DLG_DETAILS: u16 = 501;
const DLG_RUN: u16 = 502;
const DLG_PRODUCT: u16 = 503;
const ID_RUN: u32 = 510;

const PANEL_GENERAL: u16 = 1;
const PANEL_KEYS: u16 = 2;
const PANEL_APPS: u16 = 3;
const PANEL_PROCESSES: u16 = 4;
const PANEL_PERFORMANCE: u16 = 5;
const PANEL_END: u16 = 6;
const PANEL_PRIORITY: u16 = 7;
const PANEL_DETAILS: u16 = 8;
const PANEL_RUN: u16 = 9;
const PANEL_SPEED: u16 = 10;

const FRAME_ID: u32 = 300;
const TIMER_ID: u32 = 1;
const ID_VSCROLL: u32 = 20;
const ID_HSCROLL: u32 = 21;
const TITLE: &[u8] = b"Task Manager";
const HELP_FILE: &[u8] = b"TASKMGR.HLP";
const INI_APP: &[u8] = b"TASKMGR";
const SPTR_SIZEWE: i32 = 8;

const APPS: usize = 0;
const PROCS: usize = 1;
const PERF: usize = 2;
const PAGES: [&[u8]; 3] = [b"Applications", b"Processes", b"Performance"];

/// Update speeds: name and milliseconds (0: only when asked).
const SPEEDS: [(&[u8], u32); 4] = [(b"~High\t2 a second", 500), (b"~Normal\t1 a second", 1000), (b"~Low\t1 in 4 seconds", 4000), (b"~Paused", 0)];

const NCOLS: usize = 12;

/// What is kept in OS2.INI.
#[repr(C)]
#[derive(Clone, Copy)]
struct Settings {
    page: u32,
    speed: u32,
    /// Per list: the sorted column, + 256 when from the largest.
    sort: [u32; 2],
    widths: [[i32; NCOLS]; 2],
}

unsafe extern "C" {
    #[link_name = "RS2API.26"]
    fn Rs2KillProcess(pid: u32) -> u32;
    #[link_name = "DOSCALLS.236"]
    fn DosSetPriority(scope: u32, class: u32, delta: i32, id: u32) -> u32;
    #[link_name = "PMSHAPI.131"]
    fn WinSwitchToProgram(h: u32) -> u32;
}

pub struct App {
    hab: u32,
    pub frame: u32,
    client: u32,
    menu: u32,
    help: Option<&'static mut Help>,
    pub now: Sample,
    history: data::History,
    /// Samples taken (the graphs' grid moves with them).
    count: u32,
    page: usize,
    speed: usize,
    lists: [List; 2],
    back: Option<gpi::MemPs>,
    /// The font's height and descender.
    fh: i32,
    desc: i32,
    bars: [u32; 2],
    /// The column being sized: its number, where it started and its width
    /// then.
    sizing: Option<(usize, i32, i32)>,
}

static mut APP: App = App {
    hab: 0,
    frame: 0,
    client: 0,
    menu: 0,
    help: None,
    now: Sample { sys: data::System { now: 0, busy: Vec::new(), total: 0, free: 0, heap: 0, swap: 0, swap_used: 0, threads: 0 }, procs: Vec::new(), tasks: Vec::new() },
    history: data::History::new(),
    count: 0,
    page: PROCS,
    speed: 1,
    lists: [List::new(0, false), List::new(2, true)],
    back: None,
    fh: 16,
    desc: 3,
    bars: [0; 2],
    sizing: None,
};

pub fn app() -> &'static mut App {
    unsafe { &mut *core::ptr::addr_of_mut!(APP) }
}

pub fn trace(s: &[u8]) {
    pmkit::trace("taskmgr", s);
}

static mut FRAME_PROC: u32 = 0;

fn columns(a: &mut App) {
    a.lists[APPS].cols = alloc::vec![col(b"Task", 300, false), col(b"Program", 130, false), col(b"PID", 60, true), col(b"CPU %", 76, true), col(b"Memory", 96, true)];
    a.lists[PROCS].cols = alloc::vec![
        col(b"Name", 130, false),
        col(b"PID", 56, true),
        col(b"CPU %", 76, true),
        col(b"CPU Time", 92, true),
        col(b"Memory", 90, true),
        col(b"Committed", 104, true),
        col(b"Shared", 86, true),
        col(b"Threads", 82, true),
        col(b"Handles", 82, true),
        col(b"Priority", 82, false),
        col(b"Type", 90, false),
        col(b"Window or path", 320, false),
    ];
}

fn main(s: &os2::Startup) -> u32 {
    let a = app();
    a.hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(a.hab, 0) };
    if hmq == 0 {
        return 1;
    }
    let quit = |rc: u32| {
        unsafe {
            WinDestroyMsgQueue(hmq);
            WinTerminate(app().hab);
        }
        rc
    };
    if pmkit::arg(s).eq_ignore_ascii_case(b"/SELFTEST") {
        return quit(selftest::run(a.hab));
    }
    // One at a time: another start brings the first to the front.
    let mut shared = core::ptr::null_mut::<u8>();
    if unsafe { os2::DosAllocSharedMem(&mut shared, b"\\SHAREMEM\\TASKMGR\0".as_ptr(), 4096, 0x13) } != 0 {
        let me = data::own_pid();
        if let Some(s) = data::sample(a.hab, &Sample::default()) {
            let other = s.procs.iter().find(|p| p.pid != me && p.name().eq_ignore_ascii_case(b"TASKMGR.EXE")).map(|p| p.pid);
            if let Some(t) = s.tasks.iter().find(|t| Some(t.pid) == other) {
                unsafe { WinSwitchToProgram(t.handle) };
            }
        }
        return quit(0);
    }
    columns(a);
    load_settings();
    let fcf = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST | FCF_NOBYTEALIGN;
    let (frame, client) = std_window(a.hab, b"rs2 Task Manager", client_proc, CS_SIZEREDRAW, 0, fcf, TITLE, FRAME_ID);
    if frame == 0 {
        return quit(1);
    }
    a.frame = frame;
    a.client = client;
    a.menu = set_menu(frame, &menu_bar());
    a.bars = [(ID_VSCROLL, SBS_VERT), (ID_HSCROLL, SBS_HORZ)].map(|(id, style)| unsafe {
        WinCreateWindow(client, 0xffff_0000 | WC_SCROLLBAR as u32, b"\0".as_ptr(), style, 0, 0, 10, 10, client, HWND_TOP, id, core::ptr::null(), core::ptr::null())
    });
    let hps = unsafe { WinGetPS(client) };
    (a.fh, a.desc) = gpi::font_height(hps);
    a.fh = a.fh.max(8);
    unsafe { WinReleasePS(hps) };
    let mut acc: Vec<(u16, u16, u16)> = alloc::vec![(AF_VIRTUALKEY, VK_F5, IDM_REFRESH), (AF_VIRTUALKEY, VK_DELETE, IDM_END)];
    for (i, c) in [b'1', b'2', b'3'].iter().enumerate() {
        acc.push((AF_CHAR | AF_CONTROL, *c as u16, IDM_PAGE + i as u16));
    }
    for c in *b"nN" {
        acc.push((AF_CHAR | AF_CONTROL, c as u16, IDM_RUN));
    }
    set_accels(a.hab, frame, &acc);
    unsafe { FRAME_PROC = WinSubclassWindow(frame, frame_proc) };
    a.help = create_help();
    refresh();
    set_page(a.page);
    let (sw, sh) = screen();
    show_at_saved(a.hab, frame, INI_APP, b"WINDOWPOS", Some(((sw * 3 / 4).clamp(620, 1100), (sh * 2 / 3).clamp(400, 760))));
    unsafe { WinSetFocus(HWND_DESKTOP, client) };
    start_timer();
    message_loop(a.hab);
    save_position(frame, INI_APP, b"WINDOWPOS");
    save_settings();
    unsafe {
        WinStopTimer(a.hab, client, TIMER_ID);
        if let Some(h) = a.help.as_mut() {
            h.destroy(frame);
        }
        a.back = None;
        WinDestroyWindow(frame);
        os2::DosFreeMem(shared);
    }
    quit(0)
}

fn load_settings() {
    let a = app();
    let mut st = Settings { page: 0, speed: 0, sort: [0; 2], widths: [[0; NCOLS]; 2] };
    if !ini::read_struct(INI_APP, b"SETTINGS", &mut st) {
        return;
    }
    a.page = (st.page as usize).min(PERF);
    a.speed = (st.speed as usize).min(SPEEDS.len() - 1);
    for (i, l) in a.lists.iter_mut().enumerate() {
        l.sort = (st.sort[i] as usize & 0xff).min(l.cols.len() - 1);
        l.down = st.sort[i] & 0x100 != 0;
        for (c, &w) in l.cols.iter_mut().zip(&st.widths[i]) {
            if (16..=2000).contains(&w) {
                c.width = w;
            }
        }
    }
}

fn save_settings() {
    let a = app();
    let mut st = Settings { page: a.page as u32, speed: a.speed as u32, sort: [0; 2], widths: [[0; NCOLS]; 2] };
    for (i, l) in a.lists.iter().enumerate() {
        st.sort[i] = l.sort as u32 | (l.down as u32) << 8;
        for (w, c) in st.widths[i].iter_mut().zip(&l.cols) {
            *w = c.width;
        }
    }
    ini::write_struct(INI_APP, b"SETTINGS", &st);
}

fn start_timer() {
    let a = app();
    match SPEEDS[a.speed].1 {
        0 => unsafe { WinStopTimer(a.hab, a.client, TIMER_ID) },
        ms => unsafe { WinStartTimer(a.hab, a.client, TIMER_ID, ms) },
    };
}

// ---- Menus ----

const PRIORITIES: [(u16, &[u8]); 4] = [(3, b"~Critical"), (4, b"~Server"), (2, b"~Regular"), (1, b"~Idle")];

fn priority_menu() -> Menu<'static> {
    Menu::Sub(IDM_PRIORITY, b"Set ~priority", PRIORITIES.iter().map(|&(c, t)| Menu::Item(IDM_PRIORITY + c, t)).collect())
}

fn menu_bar() -> Vec<Menu<'static>> {
    alloc::vec![
        Menu::Sub(IDM_FILE, b"~File", alloc::vec![Menu::Item(IDM_RUN, b"~Run a program...\tCtrl+N"), Menu::Sep, Menu::Item(IDM_EXIT, b"E~xit\tF3")]),
        Menu::Sub(
            IDM_VIEW,
            b"~View",
            alloc::vec![
                Menu::Item(IDM_PAGE, b"~Applications\tCtrl+1"),
                Menu::Item(IDM_PAGE + 1, b"~Processes\tCtrl+2"),
                Menu::Item(IDM_PAGE + 2, b"P~erformance\tCtrl+3"),
                Menu::Sep,
                Menu::Item(IDM_REFRESH, b"~Refresh now\tF5"),
                Menu::Sub(IDM_SPEED, b"~Update speed", SPEEDS.iter().enumerate().map(|(i, s)| Menu::Item(IDM_SPEED + 1 + i as u16, s.0)).collect()),
            ]
        ),
        Menu::Sub(
            IDM_PROCESS,
            b"~Selected",
            alloc::vec![
                Menu::Item(IDM_SWITCH, b"~Switch to"),
                Menu::Item(IDM_CLOSE, b"~Close window"),
                Menu::Item(IDM_GOTO, b"~Go to process"),
                Menu::Sep,
                Menu::Item(IDM_END, b"~End process...\tDel"),
                priority_menu(),
                Menu::Sep,
                Menu::Item(IDM_DETAILS, b"~Details...\tEnter"),
            ]
        ),
        Menu::Sub(
            IDM_HELP,
            b"~Help",
            alloc::vec![
                Menu::Item(IDM_HELPINDEX, b"Help ~index"),
                Menu::Item(IDM_GENERALHELP, b"~General help"),
                Menu::Item(IDM_USINGHELP, b"~Using help"),
                Menu::Item(IDM_KEYSHELP, b"~Keys help"),
                Menu::Sep,
                Menu::Item(IDM_PRODUCT, b"~Product information"),
            ]
        ),
    ]
}

fn update_menu(menu: u32) {
    let a = app();
    for i in 0..PAGES.len() {
        menu_check(menu, IDM_PAGE + i as u16, a.page == i);
    }
    for i in 0..SPEEDS.len() {
        menu_check(menu, IDM_SPEED + 1 + i as u16, a.speed == i);
    }
    let p = chosen();
    let window = task().is_some();
    menu_enable(menu, IDM_SWITCH, window);
    menu_enable(menu, IDM_CLOSE, window);
    menu_enable(menu, IDM_GOTO, a.page == APPS && p.is_some());
    menu_enable(menu, IDM_DETAILS, p.is_some());
    let own = p.as_ref().is_some_and(|p| p.pid != 0);
    menu_enable(menu, IDM_END, own);
    menu_enable(menu, IDM_PRIORITY, own);
    for (c, _) in PRIORITIES {
        menu_check(menu, IDM_PRIORITY + c, p.as_ref().is_some_and(|p| p.priority >> 8 == c as u32));
    }
}

fn popup(x: i32, y: i32) {
    let a = app();
    let mut v = Vec::new();
    if task().is_some() {
        v.push(Menu::Item(IDM_SWITCH, b"~Switch to"));
        v.push(Menu::Item(IDM_CLOSE, b"~Close window"));
        if a.page == APPS {
            v.push(Menu::Item(IDM_GOTO, b"~Go to process"));
        }
        v.push(Menu::Sep);
    }
    v.push(Menu::Item(IDM_END, b"~End process...\tDel"));
    v.push(priority_menu());
    v.push(Menu::Sep);
    v.push(Menu::Item(IDM_DETAILS, b"~Details...\tEnter"));
    let m = popup_menu(a.client, &v);
    update_menu(m);
    let mut p = pt(x, y);
    unsafe {
        WinMapWindowPoints(a.client, HWND_DESKTOP, &mut p, 1);
        WinPopupMenu(HWND_DESKTOP, a.client, m, p.x, p.y, 0, PU_HCONSTRAIN | PU_VCONSTRAIN | PU_KEYBOARD | PU_MOUSEBUTTON1 | PU_MOUSEBUTTON2);
    }
}

fn create_help() -> Option<&'static mut Help> {
    let a = app();
    let mut items: Vec<(u16, u16)> = alloc::vec![
        (IDM_RUN, PANEL_RUN),
        (IDM_PAGE, PANEL_APPS),
        (IDM_PAGE + 1, PANEL_PROCESSES),
        (IDM_PAGE + 2, PANEL_PERFORMANCE),
        (IDM_REFRESH, PANEL_SPEED),
        (IDM_SPEED, PANEL_SPEED),
        (IDM_SWITCH, PANEL_APPS),
        (IDM_CLOSE, PANEL_APPS),
        (IDM_GOTO, PANEL_APPS),
        (IDM_END, PANEL_END),
        (IDM_PRIORITY, PANEL_PRIORITY),
        (IDM_DETAILS, PANEL_DETAILS),
    ];
    for i in 1..=4 {
        items.push((IDM_SPEED + i, PANEL_SPEED));
        items.push((IDM_PRIORITY + i, PANEL_PRIORITY));
    }
    let items: &'static [(u16, u16)] = alloc::boxed::Box::leak(items.into_boxed_slice());
    Help::create(
        a.hab,
        a.frame,
        HELP_FILE,
        b"Task Manager Help",
        &[
            HelpWindow { id: FRAME_ID as u16, ext: PANEL_GENERAL, items },
            HelpWindow { id: DLG_DETAILS, ext: PANEL_DETAILS, items: &[(1, PANEL_DETAILS), (2, PANEL_DETAILS)] },
            HelpWindow { id: DLG_RUN, ext: PANEL_RUN, items: &[(ID_RUN as u16, PANEL_RUN), (1, PANEL_RUN), (2, PANEL_RUN)] },
            HelpWindow { id: DLG_PRODUCT, ext: PANEL_GENERAL, items: &[(1, PANEL_GENERAL)] },
        ],
    )
}

fn help_request(msg: u32) {
    let a = app();
    pmkit::help::request(a.help.as_deref(), a.frame, HELP_FILE, TITLE, msg, 0, 0);
}

// ---- The numbers ----

fn process_rows(s: &Sample) -> Vec<Row> {
    let n = |v: u32| Cell::Num(v as u64, num(v as i64));
    let k = |v: u32| Cell::Num(v as u64, data::kb(v));
    s.procs
        .iter()
        .map(|p| Row {
            key: p.pid,
            cells: alloc::vec![
                Cell::Text(p.name()),
                n(p.pid),
                Cell::Num(p.load as u64, data::tenths(p.load)),
                Cell::Num(p.cpu, data::time(p.cpu)),
                k(p.memory),
                k(p.committed),
                k(p.shared),
                n(p.threads),
                n(p.handles),
                Cell::Text(data::class_name(p.priority).to_vec()),
                Cell::Text(data::type_name(p).to_vec()),
                Cell::Text(if p.title.is_empty() { p.path.clone() } else { p.title.clone() }),
            ],
        })
        .collect()
}

fn task_rows(s: &Sample) -> Vec<Row> {
    s.tasks
        .iter()
        .map(|t| {
            let p = s.procs.iter().find(|p| p.pid == t.pid).cloned().unwrap_or_default();
            Row {
                key: t.handle,
                cells: alloc::vec![
                    Cell::Text(t.title.clone()),
                    Cell::Text(if p.pid == 0 { Vec::new() } else { p.name() }),
                    Cell::Num(t.pid as u64, num(t.pid as i64)),
                    Cell::Num(p.load as u64, data::tenths(p.load)),
                    Cell::Num(p.memory as u64, data::kb(p.memory)),
                ],
            }
        })
        .collect()
}

/// Take a sample and show it.
fn refresh() {
    let a = app();
    let Some(s) = data::sample(a.hab, &a.now) else { return };
    a.history.add(&a.now.sys, &s.sys);
    a.count = a.count.wrapping_add(1);
    a.now = s;
    a.lists[APPS].set(task_rows(&a.now));
    a.lists[PROCS].set(process_rows(&a.now));
    arrange();
    invalidate(a.client);
}

/// The process the selection is about.
fn chosen() -> Option<Process> {
    let a = app();
    let pid = match a.page {
        APPS => task()?.pid,
        PROCS => a.lists[PROCS].selected?,
        _ => return None,
    };
    a.now.procs.iter().find(|p| p.pid == pid).cloned()
}

/// The window list entry it is about.
fn task() -> Option<data::Task> {
    let a = app();
    match a.page {
        APPS => a.lists[APPS].selected.and_then(|h| a.now.tasks.iter().find(|t| t.handle == h)).cloned(),
        PROCS => a.lists[PROCS].selected.and_then(|pid| a.now.tasks.iter().find(|t| t.pid == pid)).cloned(),
        _ => None,
    }
}

// ---- The window ----

fn line_height() -> i32 {
    app().fh + 3
}

fn tab_height() -> i32 {
    app().fh + 12
}

fn status_height() -> i32 {
    app().fh + 6
}

/// The page's area in the client window, scroll bars included.
fn body() -> RectL {
    let r = window_rect(app().client);
    RectL::new(4, status_height(), (r.r - 4).max(8), (r.t - tab_height()).max(status_height() + 8))
}

fn needs_bars(l: &List, r: &RectL) -> (bool, bool) {
    let (cx, cy) = unsafe { (WinQuerySysValue(HWND_DESKTOP, SV_CXVSCROLL), WinQuerySysValue(HWND_DESKTOP, SV_CYHSCROLL)) };
    let fits = |r: &RectL| l.rows.len() <= List::page(r, line_height());
    let mut v = !fits(r);
    let h = l.width() > r.width() - if v { cx } else { 0 };
    if h && !v {
        v = !fits(&RectL::new(r.l, r.b + cy, r.r, r.t));
    }
    (v, h)
}

/// The list's area, without the scroll bars it needs.
fn list_rect() -> RectL {
    let a = app();
    let mut r = body();
    let (v, h) = needs_bars(&a.lists[a.page.min(PROCS)], &r);
    unsafe {
        if v {
            r.r -= WinQuerySysValue(HWND_DESKTOP, SV_CXVSCROLL);
        }
        if h {
            r.b += WinQuerySysValue(HWND_DESKTOP, SV_CYHSCROLL);
        }
    }
    r
}

/// Put the scroll bars where they belong and set them.
fn arrange() {
    let a = app();
    if a.page == PERF {
        for b in a.bars {
            unsafe { WinShowWindow(b, 0) };
        }
        return;
    }
    let (full, r) = (body(), list_rect());
    let line = line_height();
    let l = &mut a.lists[a.page];
    l.clamp(&r, line);
    let page = List::page(&r, line) as i32;
    let place = |b: u32, on: bool, r: RectL, pos: i32, seen: i32, all: i32| unsafe {
        if on {
            let s = window_pos(b);
            if (s.x, s.y, s.cx, s.cy) != (r.l, r.b, r.width(), r.height()) {
                WinSetWindowPos(b, 0, r.l, r.b, r.width(), r.height(), SWP_SIZE | SWP_MOVE);
            }
            send(b, SBM_SETSCROLLBAR, pos as u32, mp(0, (all - seen).max(0) as u32));
            send(b, SBM_SETTHUMBSIZE, mp(seen as u32, all as u32), 0);
        }
        if (WinIsWindowVisible(b) != 0) != on {
            WinShowWindow(b, on as u32);
        }
    };
    place(a.bars[0], r.r < full.r, RectL::new(r.r, r.b, full.r, r.t), l.top as i32, page, l.rows.len() as i32);
    place(a.bars[1], r.b > full.b, RectL::new(r.l, full.b, r.r, r.b), l.left, r.width(), l.width());
}

fn set_page(p: usize) {
    let a = app();
    a.page = p.min(PERF);
    arrange();
    invalidate(a.client);
}

fn tab_rect(hps: u32, i: usize, top: i32) -> RectL {
    let mut x = 4;
    for t in &PAGES[..i] {
        x += gpi::text_width(hps, t) + 26;
    }
    RectL::new(x, top - tab_height(), x + gpi::text_width(hps, PAGES[i]) + 24, top - 3)
}

fn draw(hps: u32, w: i32, h: i32) {
    let a = app();
    let c = Colors::system();
    gpi::fill(hps, RectL::new(0, 0, w, h), c.face);
    let r = body();
    // The tabs; the page shown is open to its page.
    gpi::color(hps, c.light);
    gpi::line(hps, 0, r.t, w - 1, r.t);
    for (i, t) in PAGES.iter().enumerate() {
        let mut b = tab_rect(hps, i, h);
        let here = i == a.page;
        if !here {
            b.t -= 3;
        }
        gpi::fill(hps, RectL::new(b.l, b.b, b.r, b.t), c.face);
        gpi::color(hps, c.light);
        gpi::line(hps, b.l, b.b, b.l, b.t - 2);
        gpi::line(hps, b.l + 1, b.t - 1, b.r - 2, b.t - 1);
        if !here {
            gpi::line(hps, b.l, r.t, b.r, r.t);
        }
        gpi::color(hps, c.dark);
        gpi::line(hps, b.r - 1, r.t + 1, b.r - 1, b.t - 2);
        gpi::text_at(hps, b.l + 12, b.b + 4 + a.desc, t, c.text);
    }
    if a.page == PERF {
        graphs::draw(hps, &r, a.fh, a.desc, &a.now, &a.history, a.count, &c);
    } else {
        let lr = list_rect();
        a.lists[a.page].draw(hps, &lr, line_height(), a.desc, &c);
        // Columns and rows cut at the edges reach past them: the margins
        // are drawn after the list (and the status line below).
        gpi::fill(hps, RectL::new(0, 0, r.l - 1, r.t), c.face);
        gpi::fill(hps, RectL::new(r.r + 1, 0, w, r.t), c.face);
        gpi::bevel(hps, RectL::new(r.l - 1, r.b - 1, r.r + 1, r.t), c.dark, c.light, 1);
    }
    let sr = RectL::new(0, 0, w, r.b - 1);
    gpi::fill(hps, sr, c.face);
    let s = &a.now;
    let count = s.procs.iter().filter(|p| p.pid != 0).count();
    let text = alloc::format!("Processes: {count}     Threads: {}     CPU usage: ", s.sys.threads);
    let text = [text.as_bytes(), &data::tenths(a.history.now()), b"%     Memory: ", &data::mb(s.sys.used()), b" of ", &data::mb(s.sys.total), if SPEEDS[a.speed].1 == 0 { b"     (paused)" } else { b"" }].concat();
    gpi::text_at(hps, 8, 3 + a.desc, &text, c.text);
}

fn paint(hwnd: u32) {
    let a = app();
    let mut upd = RectL::default();
    let hps = unsafe { WinBeginPaint(hwnd, 0, &mut upd) };
    let r = window_rect(hwnd);
    let (w, h) = (r.width().max(1), r.height().max(1));
    if a.back.as_ref().is_none_or(|b| b.cx != w || b.cy != h) {
        a.back = gpi::MemPs::new(a.hab, w, h);
    }
    match &a.back {
        Some(b) => {
            draw(b.hps, w, h);
            b.blit_to(hps, 0, 0);
        }
        None => {
            gpi::rgb_mode(hps);
            draw(hps, w, h);
        }
    }
    unsafe { WinEndPaint(hps) };
}

// ---- What the user asks for ----

/// Whether process `p` is still that one (its ID was not used again).
fn same(p: &Process) -> bool {
    data::sample(app().hab, &Sample::default()).is_some_and(|s| s.procs.iter().any(|o| o.pid == p.pid && o.started == p.started))
}

fn end_process() {
    let a = app();
    let Some(p) = chosen().filter(|p| p.pid != 0) else { return };
    if p.pid == data::own_pid() {
        post(a.frame, WM_QUIT, 0, 0);
        return;
    }
    let mut t = b"End ".to_vec();
    t.extend_from_slice(&p.name());
    t.extend_from_slice(alloc::format!(" (process {})?\n\nIt ends at once and loses what it has not saved.", p.pid).as_bytes());
    if data::vital(&p) {
        t.extend_from_slice(b"\n\nThe system needs this program: the desktop, or all of the system, stops working without it.");
    }
    if message(a.frame, &t, TITLE, MB_YESNO | MB_DEFBUTTON2 | MB_WARNING) != MBID_YES {
        return;
    }
    if same(&p) {
        let rc = unsafe { Rs2KillProcess(p.pid) };
        if rc != 0 {
            message(a.frame, alloc::format!("The process could not be ended (error {rc}).").as_bytes(), TITLE, MB_OK | MB_ERROR);
        }
        unsafe { os2::DosSleep(100) };
    }
    refresh();
}

fn set_priority(class: u16) {
    let a = app();
    let Some(p) = chosen().filter(|p| p.pid != 0) else { return };
    if class == 3 && message(a.frame, b"A busy program of critical priority leaves no time for the others, this one included.\n\nGive it that priority?", TITLE, MB_YESNO | MB_DEFBUTTON2 | MB_WARNING) != MBID_YES {
        return;
    }
    let rc = if same(&p) { unsafe { DosSetPriority(1, class as u32, 0, p.pid) } } else { 303 };
    if rc != 0 {
        message(a.frame, alloc::format!("The priority could not be set (error {rc}).").as_bytes(), TITLE, MB_OK | MB_ERROR);
    }
    refresh();
}

/// Start a command as START does, whatever kind of program it is.
fn run(command: &[u8]) -> u32 {
    let shell = [&[boot_drive()][..], b":\\OS2\\CMD.EXE\0"].concat();
    let args = [&b"CMD.EXE\0/C START "[..], command, b"\0\0"].concat();
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    let mut fail = [0u8; 64];
    // EXEC_BACKGROUND.
    unsafe { os2::DosExecPgm(fail.as_mut_ptr(), 64, 4, args.as_ptr(), core::ptr::null(), &mut res, shell.as_ptr()) }
}

extern "C" fn run_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            dlg_msg(h, ID_RUN, EM_SETTEXTLIMIT, 250, 0);
            unsafe { WinSetFocus(HWND_DESKTOP, item(h, ID_RUN)) };
            1
        }
        WM_COMMAND => {
            let id = lo(mp1);
            if id == DID_OK {
                let t = item_text(h, ID_RUN);
                if t.iter().all(|&c| c == b' ') {
                    return 0;
                }
                let rc = run(&t);
                if rc != 0 {
                    message(h, alloc::format!("The program could not be started (error {rc}).").as_bytes(), TITLE, MB_OK | MB_ERROR);
                    return 0;
                }
            }
            if id == DID_OK || id == DID_CANCEL {
                unsafe { WinDismissDlg(h, id) };
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

fn run_dialog_box() {
    let tpl = template(
        dialog_frame(b"Run a Program", DLG_RUN, 240, 62),
        alloc::vec![
            label(b"Program or command, with its parameters:", (10, 46, 220, 9), DT_LEFT),
            entry((12, 32, 214, 9), ID_RUN, 0),
            button(b"Run", (10, 7, 46), DID_OK, BS_DEFAULT),
            button(b"Cancel", (62, 7, 46), DID_CANCEL, 0),
            help_button((114, 7, 46), 0x3f5),
        ],
    );
    run_dialog(app().frame, run_proc, &tpl, 0);
}

fn command(id: u16) {
    let a = app();
    match id {
        IDM_RUN => run_dialog_box(),
        IDM_EXIT => {
            post(a.frame, WM_QUIT, 0, 0);
        }
        IDM_REFRESH => refresh(),
        IDM_SWITCH => {
            if let Some(t) = task() {
                unsafe { WinSwitchToProgram(t.handle) };
            }
        }
        IDM_CLOSE => {
            if let Some(t) = task() {
                post(t.hwnd, WM_SYSCOMMAND, SC_CLOSE as u32, 0);
            }
        }
        IDM_GOTO => {
            if let Some(p) = chosen() {
                a.lists[PROCS].selected = Some(p.pid);
                a.page = PROCS;
                a.lists[PROCS].reveal(&list_rect(), line_height());
                set_page(PROCS);
            }
        }
        IDM_END => end_process(),
        IDM_DETAILS => {
            if let Some(p) = chosen() {
                details::show(&p);
            }
        }
        IDM_HELPINDEX => help_request(HM_HELP_INDEX),
        IDM_GENERALHELP => help_request(HM_EXT_HELP),
        IDM_USINGHELP => help_request(HM_DISPLAY_HELP),
        IDM_KEYSHELP => help_request(HM_KEYS_HELP),
        IDM_PRODUCT => product_info(a.frame, DLG_PRODUCT, b"Task Manager - Product Information", b"Task Manager", &[b"rs2 (OS/2 Warp 4.52 compatible)", b"Shows and controls the programs that run."]),
        x if (IDM_PAGE..IDM_PAGE + 3).contains(&x) => set_page((x - IDM_PAGE) as usize),
        x if x > IDM_SPEED && x <= IDM_SPEED + SPEEDS.len() as u16 => {
            a.speed = (x - IDM_SPEED - 1) as usize;
            start_timer();
            invalidate(a.client);
        }
        x if x > IDM_PRIORITY && x <= IDM_PRIORITY + 4 => set_priority(x - IDM_PRIORITY),
        _ => {}
    }
}

fn button_down(x: i32, y: i32, twice: bool) {
    let a = app();
    unsafe { WinSetFocus(HWND_DESKTOP, a.client) };
    let h = window_rect(a.client).t;
    if y > h - tab_height() {
        let hps = unsafe { WinGetPS(a.client) };
        let hit = (0..PAGES.len()).find(|&i| tab_rect(hps, i, h).contains(x, y));
        unsafe { WinReleasePS(hps) };
        if let Some(i) = hit {
            set_page(i);
        }
        return;
    }
    if a.page == PERF {
        return;
    }
    let (r, line) = (list_rect(), line_height());
    let l = &mut a.lists[a.page];
    match l.hit(&r, line, x, y) {
        Hit::Header(c) => l.sort_by(c),
        Hit::Edge(c) => {
            a.sizing = Some((c, x, l.cols[c].width));
            unsafe { WinSetCapture(HWND_DESKTOP, a.client) };
        }
        Hit::Row(i) => {
            l.select(i);
            if twice {
                enter();
            }
        }
        Hit::Nothing => l.selected = None,
    }
    invalidate(a.client);
}

/// Enter or a double-click: a window comes to the front, a process shows
/// its details.
fn enter() {
    command(if app().page == APPS { IDM_SWITCH } else { IDM_DETAILS });
}

fn scroll(vertical: bool, cmd: u32, pos: i32) {
    let a = app();
    if a.page == PERF {
        return;
    }
    let (r, line) = (list_rect(), line_height());
    let l = &mut a.lists[a.page];
    let page = if vertical { List::page(&r, line) as i32 } else { r.width() };
    let step = if vertical { 1 } else { 24 };
    let at = if vertical { l.top as i32 } else { l.left };
    let to = match cmd {
        SB_LINEUP => at - step,
        SB_LINEDOWN => at + step,
        3 => at - page,
        4 => at + page,
        // SB_SLIDERTRACK, SB_SLIDERPOSITION.
        5 | 6 => pos,
        _ => return,
    }
    .max(0);
    if vertical {
        l.top = to as usize;
    } else {
        l.left = to;
    }
    arrange();
    invalidate(a.client);
}

fn char_key(mp1: u32, mp2: u32) -> bool {
    let a = app();
    let (fl, ch, vk) = (lo(mp1), lo(mp2) as u8, hi(mp2) as u16);
    if fl & KC_KEYUP != 0 {
        return false;
    }
    if fl & KC_VIRTUALKEY != 0 {
        match vk {
            VK_F3 => {
                command(IDM_EXIT);
                return true;
            }
            VK_TAB => {
                let n = PAGES.len();
                set_page((a.page + if fl & KC_SHIFT != 0 { n - 1 } else { 1 }) % n);
                return true;
            }
            VK_ENTER | VK_NEWLINE if a.page != PERF => {
                enter();
                return true;
            }
            _ => {}
        }
        if a.page != PERF && a.lists[a.page].key(vk, &list_rect(), line_height()) {
            arrange();
            invalidate(a.client);
            return true;
        }
    }
    if fl & KC_CHAR != 0 && fl & (KC_CTRL | KC_ALT) == 0 && ch > b' ' && a.page != PERF && a.lists[a.page].letter(ch) {
        a.lists[a.page].reveal(&list_rect(), line_height());
        arrange();
        invalidate(a.client);
        return true;
    }
    false
}

extern "C" fn frame_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    let old: WndProc = unsafe { core::mem::transmute::<u32, WndProc>(FRAME_PROC) };
    if m == WM_ADJUSTWINDOWPOS && mp1 != 0 {
        let swp = unsafe { &mut *(mp1 as *mut Swp) };
        if swp.fl & SWP_SIZE != 0 && swp.fl & SWP_MINIMIZE == 0 {
            swp.cx = swp.cx.max(480);
            swp.cy = swp.cy.max(360);
        }
    }
    old(h, m, mp1, mp2)
}

extern "C" fn client_proc(hwnd: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let a = app();
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBACKGROUND => 0,
        WM_TIMER if lo(mp1) == TIMER_ID => {
            refresh();
            0
        }
        WM_COMMAND => {
            command(lo(mp1) as u16);
            0
        }
        WM_INITMENU => {
            update_menu(a.menu);
            0
        }
        WM_CHAR => {
            if char_key(mp1, mp2) {
                return 1;
            }
            unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) }
        }
        WM_BUTTON1DOWN | WM_BUTTON1DBLCLK => {
            let (x, y) = mouse_xy(mp1);
            button_down(x, y, msg == WM_BUTTON1DBLCLK);
            1
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_xy(mp1);
            if let Some((c, from, width)) = a.sizing {
                a.lists[a.page].cols[c].width = (width + x - from).clamp(24, 2000);
                arrange();
                invalidate(hwnd);
                return 1;
            }
            let edge = a.page != PERF && matches!(a.lists[a.page].hit(&list_rect(), line_height(), x, y), Hit::Edge(_));
            unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, if edge { SPTR_SIZEWE } else { SPTR_ARROW }, 0)) };
            1
        }
        WM_BUTTON1UP => {
            if a.sizing.take().is_some() {
                unsafe { WinSetCapture(HWND_DESKTOP, 0) };
            }
            1
        }
        WM_BUTTON2UP => {
            let (x, y) = mouse_xy(mp1);
            if a.page != PERF {
                let l = &mut a.lists[a.page];
                if let Hit::Row(i) = l.hit(&list_rect(), line_height(), x, y) {
                    l.select(i);
                    invalidate(hwnd);
                    popup(x, y);
                }
            }
            1
        }
        WM_VSCROLL | WM_HSCROLL => {
            scroll(msg == WM_VSCROLL, hi(mp2), lo(mp2) as i32);
            0
        }
        WM_SIZE => {
            arrange();
            invalidate(hwnd);
            0
        }
        HM_QUERY_KEYS_HELP => PANEL_KEYS as u32,
        HM_ERROR => {
            trace(alloc::format!("help error {:#x}", mp1).as_bytes());
            0
        }
        _ => unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) },
    }
}
