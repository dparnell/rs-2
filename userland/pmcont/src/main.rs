//! PMCONT.EXE: the Containers window (docs/LINUX.md): containers, images
//! and volumes, a page for each, with what can be done with them on
//! buttons, in the Selected menu and in a line's pop-up menu.
//!
//! The containers come from the kernel once a second (data.rs). Everything
//! else is a run of CONTAINE.EXE (job.rs): images and volumes
//! (`CONTAINE list`, after each job and every few seconds while one of
//! their pages is shown) and all that changes something, so the window does
//! just what the command does. Terminals are sessions with CONTAINE.EXE.
//!
//! Position, page, sorting and column widths are kept in OS2.INI
//! (application `PMCONT`). `PMCONT /SELFTEST` checks the parts that need no
//! window and prints PASS/FAIL lines; lines `[pmcont] ...` on the serial
//! port tell what the window shows.

#![no_std]
#![no_main]

extern crate alloc;

mod data;
mod dialogs;
mod job;
mod selftest;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use pmkit::gpi;
use pmkit::help::{Help, HelpWindow};
use pmkit::list::{col, Bars, Cell, Colors, Hit, List, Row};
use pmkit::*;

use data::{ansi, short, Container, Image, Volume};
use job::Job;

os2::entry!(main);

const IDM_FILE: u16 = 100;
const IDM_NEW: u16 = 101;
const IDM_GET: u16 = 102;
const IDM_CANCEL: u16 = 103;
const IDM_EXIT: u16 = 104;
const IDM_VIEW: u16 = 200;
/// The pages' commands: IDM_PAGE + page.
const IDM_PAGE: u16 = 201;
const IDM_REFRESH: u16 = 210;
const IDM_SELECTED: u16 = 300;
const IDM_START: u16 = 301;
const IDM_STOP: u16 = 302;
const IDM_AGAIN: u16 = 303;
const IDM_KILL: u16 = 304;
const IDM_TERMINAL: u16 = 305;
const IDM_LOG: u16 = 306;
const IDM_DETAILS: u16 = 307;
const IDM_REMOVE: u16 = 308;
/// IDM_RESTART + 1 + policy sets it.
const IDM_RESTART: u16 = 310;
const IDM_HELP: u16 = 400;
const IDM_HELPINDEX: u16 = 401;
const IDM_GENERALHELP: u16 = 402;
const IDM_USINGHELP: u16 = 403;
const IDM_KEYSHELP: u16 = 404;
const IDM_PRODUCT: u16 = 405;

const DLG_PRODUCT: u16 = 505;

const PANEL_GENERAL: u16 = 1;
const PANEL_KEYS: u16 = 2;
const PANEL_CONTAINERS: u16 = 3;
const PANEL_IMAGES: u16 = 4;
const PANEL_VOLUMES: u16 = 5;
const PANEL_NEW: u16 = 6;
const PANEL_GET: u16 = 7;
const PANEL_RESTART: u16 = 8;
const PANEL_LOG: u16 = 9;
const PANEL_REMOVE: u16 = 10;

const FRAME_ID: u32 = 300;
const TIMER_ID: u32 = 1;
/// Images and volumes are asked for again after this many seconds.
const LIST_SECS: u32 = 15;
pub const TITLE: &[u8] = b"Containers";
const HELP_FILE: &[u8] = b"PMCONT.HLP";
const INI_APP: &[u8] = b"PMCONT";
const SHARED: &[u8] = b"\\SHAREMEM\\PMCONT\0";
const SPTR_SIZEWE: i32 = 8;

const CONTAINERS: usize = 0;
const IMAGES: usize = 1;
const VOLUMES: usize = 2;
const PAGES: [&[u8]; 3] = [b"Containers", b"Images", b"Volumes"];

/// The restart policies: for the command, and for people.
pub const POLICIES: [(&str, &[u8]); 4] = [("no", b"No"), ("on-failure", b"If it failed"), ("always", b"Always"), ("unless-stopped", b"Unless it was stopped")];

/// The buttons: on which page, command, text.
const BUTTONS: [(usize, u16, &[u8]); 11] = [
    (CONTAINERS, IDM_NEW, b"New..."),
    (CONTAINERS, IDM_START, b"Start"),
    (CONTAINERS, IDM_STOP, b"Stop"),
    (CONTAINERS, IDM_TERMINAL, b"Terminal"),
    (CONTAINERS, IDM_LOG, b"Output..."),
    (CONTAINERS, IDM_DETAILS, b"Details..."),
    (CONTAINERS, IDM_REMOVE, b"Remove..."),
    (IMAGES, IDM_GET, b"Get an image..."),
    (IMAGES, IDM_NEW, b"New container..."),
    (IMAGES, IDM_REMOVE, b"Remove..."),
    (VOLUMES, IDM_REMOVE, b"Remove..."),
];

const NCOLS: usize = 9;

/// What is kept in OS2.INI.
#[repr(C)]
#[derive(Clone, Copy)]
struct Settings {
    page: u32,
    /// Per list: the sorted column, + 256 when from the largest.
    sort: [u32; 3],
    widths: [[i32; NCOLS]; 3],
}

pub struct App {
    pub hab: u32,
    pub frame: u32,
    client: u32,
    menu: u32,
    help: Option<&'static mut Help>,
    pub containers: Vec<Container>,
    pub images: Vec<Image>,
    volumes: Vec<Volume>,
    /// `CONTAINE list` has answered once (it also tells the kernel where
    /// the containers from before the last start are).
    ready: bool,
    jobs: Vec<Job>,
    last_key: u32,
    /// Seconds since the last list.
    age: u32,
    pub form: dialogs::Form,
    page: usize,
    lists: [List; 3],
    buttons: Vec<u32>,
    back: Option<gpi::MemPs>,
    /// The font's height and descender.
    fh: i32,
    desc: i32,
    bars: Bars,
    /// The column being sized: its number, where it started and its width
    /// then.
    sizing: Option<(usize, i32, i32)>,
}

static mut APP: Option<App> = None;

pub fn app() -> &'static mut App {
    unsafe { (*core::ptr::addr_of_mut!(APP)).as_mut().unwrap() }
}

pub fn trace(s: &[u8]) {
    pmkit::trace("pmcont", s);
}

static mut FRAME_PROC: u32 = 0;

fn lists() -> [List; 3] {
    let mut l = [List::new(0, false), List::new(0, false), List::new(0, false)];
    l[CONTAINERS].cols = alloc::vec![
        col(b"Name", 130, false),
        col(b"Image", 170, false),
        col(b"State", 90, false),
        col(b"Ports", 120, false),
        col(b"Volumes", 110, false),
        col(b"Created", 130, false),
        col(b"Programs", 84, true),
        col(b"Number", 70, true),
        col(b"Command", 260, false),
    ];
    l[IMAGES].cols = alloc::vec![col(b"Name", 300, false), col(b"Size", 90, true), col(b"Used by", 220, false), col(b"ID", 120, false)];
    l[VOLUMES].cols = alloc::vec![col(b"Name", 300, false), col(b"Size", 90, true), col(b"Used by", 220, false)];
    l
}

fn main(s: &os2::Startup) -> u32 {
    if pmkit::arg(s).eq_ignore_ascii_case(b"/SELFTEST") {
        return selftest::run();
    }
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    if hmq == 0 {
        os2::println!("PMCONT: Presentation Manager is not available (CONTAINER works without it)");
        return 1;
    }
    let quit = |rc: u32| {
        unsafe {
            WinDestroyMsgQueue(hmq);
            WinTerminate(hab);
        }
        rc
    };
    // One at a time: another start brings the first to the front.
    let mut shared = core::ptr::null_mut::<u8>();
    if unsafe { os2::DosAllocSharedMem(&mut shared, SHARED.as_ptr(), 4096, 0x13) } != 0 {
        if unsafe { os2::DosGetNamedSharedMem(&mut shared, SHARED.as_ptr(), 1) } == 0 {
            unsafe { WinSetActiveWindow(HWND_DESKTOP, *(shared as *const u32)) };
        }
        return quit(0);
    }
    unsafe {
        APP = Some(App {
            hab,
            frame: 0,
            client: 0,
            menu: 0,
            help: None,
            containers: Vec::new(),
            images: Vec::new(),
            volumes: Vec::new(),
            ready: false,
            jobs: Vec::new(),
            last_key: 0,
            age: 0,
            form: Default::default(),
            page: CONTAINERS,
            lists: lists(),
            buttons: Vec::new(),
            back: None,
            fh: 16,
            desc: 3,
            bars: Bars::none(),
            sizing: None,
        })
    };
    let a = app();
    load_settings();
    let fcf = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST | FCF_NOBYTEALIGN;
    let (frame, client) = std_window(a.hab, b"rs2 Containers", client_proc, CS_SIZEREDRAW, 0, fcf, TITLE, FRAME_ID);
    if frame == 0 {
        return quit(1);
    }
    unsafe { *(shared as *mut u32) = frame };
    a.frame = frame;
    a.client = client;
    a.menu = set_menu(frame, &menu_bar());
    a.bars = Bars::create(client, 20, 21);
    let hps = unsafe { WinGetPS(client) };
    (a.fh, a.desc) = gpi::font_height(hps);
    a.fh = a.fh.max(8);
    for (_, id, t) in BUTTONS {
        let (t, cx) = (z(t), gpi::text_width(hps, t) + 26);
        let style = BS_PUSHBUTTON | BS_NOPOINTERFOCUS;
        a.buttons.push(unsafe { WinCreateWindow(client, 0xffff_0000 | WC_BUTTON as u32, t.as_ptr(), style, 0, 0, cx, a.fh + 10, client, HWND_TOP, id as u32, core::ptr::null(), core::ptr::null()) });
    }
    unsafe { WinReleasePS(hps) };
    let mut acc: Vec<(u16, u16, u16)> = alloc::vec![(AF_VIRTUALKEY, VK_F5, IDM_REFRESH), (AF_VIRTUALKEY, VK_DELETE, IDM_REMOVE)];
    for (i, c) in [b'1', b'2', b'3'].iter().enumerate() {
        acc.push((AF_CHAR | AF_CONTROL, *c as u16, IDM_PAGE + i as u16));
    }
    for (keys, id) in [(b"nN", IDM_NEW), (b"gG", IDM_GET), (b"oO", IDM_LOG), (b"tT", IDM_TERMINAL)] {
        for c in *keys {
            acc.push((AF_CHAR | AF_CONTROL, c as u16, id));
        }
    }
    set_accels(a.hab, frame, &acc);
    unsafe { FRAME_PROC = WinSubclassWindow(frame, frame_proc) };
    a.help = create_help();
    set_page(a.page);
    let (sw, sh) = screen();
    show_at_saved(a.hab, frame, INI_APP, b"WINDOWPOS", Some(((sw * 3 / 4).clamp(640, 1000), (sh * 3 / 5).clamp(380, 640))));
    unsafe { WinSetFocus(HWND_DESKTOP, client) };
    if job::program().is_none() {
        message(frame, b"CONTAINE.EXE, the program that runs containers, was not found in \\OS2\\APPS or along PATH.", TITLE, MB_OK | MB_ERROR);
    }
    ask_list();
    unsafe { WinStartTimer(a.hab, client, TIMER_ID, 1000) };
    // (WM_QUIT comes from Close; with work going on, it asks.)
    loop {
        message_loop(a.hab);
        if leave() {
            break;
        }
    }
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

/// Whether the window may close now.
fn leave() -> bool {
    let a = app();
    let Some(j) = a.jobs.iter().find(|j| !j.list) else { return true };
    let t = [&ansi(&j.what)[..], b" is not finished.\n\nClose the window and break it off?"].concat();
    if message(a.frame, &t, TITLE, MB_YESNO | MB_DEFBUTTON2 | MB_WARNING) != MBID_YES {
        return false;
    }
    a.jobs.iter_mut().for_each(Job::kill);
    true
}

fn load_settings() {
    let a = app();
    let mut st = Settings { page: 0, sort: [0; 3], widths: [[0; NCOLS]; 3] };
    if !ini::read_struct(INI_APP, b"SETTINGS", &mut st) {
        return;
    }
    a.page = (st.page as usize).min(VOLUMES);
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
    let mut st = Settings { page: a.page as u32, sort: [0; 3], widths: [[0; NCOLS]; 3] };
    for (i, l) in a.lists.iter().enumerate() {
        st.sort[i] = l.sort as u32 | (l.down as u32) << 8;
        for (w, c) in st.widths[i].iter_mut().zip(&l.cols) {
            *w = c.width;
        }
    }
    ini::write_struct(INI_APP, b"SETTINGS", &st);
}

// ---- Menus ----

fn restart_menu() -> Menu<'static> {
    Menu::Sub(IDM_RESTART, b"Start a~gain by itself", POLICIES.iter().enumerate().map(|(i, p)| Menu::Item(IDM_RESTART + 1 + i as u16, p.1)).collect())
}

fn selected_menu() -> Vec<Menu<'static>> {
    alloc::vec![
        Menu::Item(IDM_START, b"~Start"),
        Menu::Item(IDM_STOP, b"S~top"),
        Menu::Item(IDM_AGAIN, b"St~op and start"),
        Menu::Item(IDM_KILL, b"~End at once..."),
        Menu::Sep,
        Menu::Item(IDM_TERMINAL, b"Ter~minal\tCtrl+T"),
        Menu::Item(IDM_LOG, b"O~utput...\tCtrl+O"),
        Menu::Item(IDM_DETAILS, b"~Details...\tEnter"),
        Menu::Sep,
        restart_menu(),
        Menu::Sep,
        Menu::Item(IDM_REMOVE, b"~Remove...\tDel"),
    ]
}

fn menu_bar() -> Vec<Menu<'static>> {
    alloc::vec![
        Menu::Sub(
            IDM_FILE,
            b"~File",
            alloc::vec![
                Menu::Item(IDM_NEW, b"~New container...\tCtrl+N"),
                Menu::Item(IDM_GET, b"~Get an image...\tCtrl+G"),
                Menu::Item(IDM_CANCEL, b"~Break off getting it"),
                Menu::Sep,
                Menu::Item(IDM_EXIT, b"E~xit\tF3"),
            ]
        ),
        Menu::Sub(
            IDM_VIEW,
            b"~View",
            alloc::vec![
                Menu::Item(IDM_PAGE, b"~Containers\tCtrl+1"),
                Menu::Item(IDM_PAGE + 1, b"~Images\tCtrl+2"),
                Menu::Item(IDM_PAGE + 2, b"~Volumes\tCtrl+3"),
                Menu::Sep,
                Menu::Item(IDM_REFRESH, b"~Refresh now\tF5"),
            ]
        ),
        Menu::Sub(IDM_SELECTED, b"~Selected", selected_menu()),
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

/// Whether a command can be given now.
fn can(id: u16) -> bool {
    let a = app();
    let c = container();
    let free = c.is_some_and(|c| !a.jobs.iter().any(|j| j.id == c.id));
    match id {
        IDM_START => free && c.is_some_and(|c| !c.active()),
        IDM_STOP | IDM_AGAIN | IDM_KILL => free && c.is_some_and(Container::active),
        IDM_TERMINAL => free && c.is_some_and(Container::running),
        IDM_LOG | IDM_DETAILS => c.is_some(),
        IDM_RESTART..=314 => free,
        IDM_REMOVE => free || image().is_some() || volume().is_some(),
        IDM_CANCEL => a.jobs.iter().any(|j| j.fetch),
        _ => true,
    }
}

fn update_menu(menu: u32) {
    let a = app();
    for i in 0..PAGES.len() {
        menu_check(menu, IDM_PAGE + i as u16, a.page == i);
    }
    for id in [IDM_CANCEL, IDM_START, IDM_STOP, IDM_AGAIN, IDM_KILL, IDM_TERMINAL, IDM_LOG, IDM_DETAILS, IDM_RESTART, IDM_REMOVE] {
        menu_enable(menu, id, can(id));
    }
    for i in 0..POLICIES.len() {
        menu_check(menu, IDM_RESTART + 1 + i as u16, container().is_some_and(|c| c.policy.0 == i as u32));
    }
}

fn popup(x: i32, y: i32) {
    let a = app();
    let m = match a.page {
        CONTAINERS => popup_menu(a.client, &selected_menu()),
        IMAGES => popup_menu(a.client, &[Menu::Item(IDM_NEW, b"~New container...\tCtrl+N"), Menu::Sep, Menu::Item(IDM_REMOVE, b"~Remove...\tDel")]),
        _ => popup_menu(a.client, &[Menu::Item(IDM_REMOVE, b"~Remove...\tDel")]),
    };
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
        (IDM_NEW, PANEL_NEW),
        (IDM_GET, PANEL_GET),
        (IDM_CANCEL, PANEL_GET),
        (IDM_PAGE, PANEL_CONTAINERS),
        (IDM_PAGE + 1, PANEL_IMAGES),
        (IDM_PAGE + 2, PANEL_VOLUMES),
        (IDM_LOG, PANEL_LOG),
        (IDM_REMOVE, PANEL_REMOVE),
    ];
    items.extend([IDM_START, IDM_STOP, IDM_AGAIN, IDM_KILL, IDM_TERMINAL, IDM_DETAILS].map(|i| (i, PANEL_CONTAINERS)));
    items.extend((0..5).map(|i| (IDM_RESTART + i, PANEL_RESTART)));
    let items: &'static [(u16, u16)] = Box::leak(items.into_boxed_slice());
    let window = |id, ext| HelpWindow { id, ext, items: &[] };
    Help::create(
        a.hab,
        a.frame,
        HELP_FILE,
        b"Containers Help",
        &[
            HelpWindow { id: FRAME_ID as u16, ext: PANEL_GENERAL, items },
            window(dialogs::DLG_NEW, PANEL_NEW),
            window(dialogs::DLG_GET, PANEL_GET),
            window(dialogs::DLG_LOG, PANEL_LOG),
            window(dialogs::DLG_DETAILS, PANEL_CONTAINERS),
            window(DLG_PRODUCT, PANEL_GENERAL),
        ],
    )
}

fn help_request(msg: u32) {
    let a = app();
    pmkit::help::request(a.help.as_deref(), a.frame, HELP_FILE, TITLE, msg, 0, 0);
}

// ---- What is shown ----

/// A name as a list's key.
fn key_of(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

fn users(f: impl Fn(&Container) -> bool) -> String {
    app().containers.iter().filter(|c| f(c)).map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn uses(c: &Container, volume: &str) -> bool {
    c.volumes.iter().any(|v| v.0 == volume)
}

fn show_rows() {
    let a = app();
    let t = |s: &str| Cell::Text(ansi(s));
    let n = |v: u64| Cell::Num(v, num(v as i64));
    let s = |v: u64| Cell::Num(v, data::size(v));
    let rows = a
        .containers
        .iter()
        .map(|c| Row {
            key: c.id,
            cells: alloc::vec![
                t(&c.name),
                t(short(&c.image)),
                t(a.jobs.iter().find(|j| j.id == c.id).map_or(&c.state, |j| j.state)),
                t(&c.ports),
                t(&c.volume_list()),
                Cell::Text(data::when(c.created)),
                n(c.programs as u64),
                n(c.id as u64),
                t(&c.command),
            ],
        })
        .collect();
    a.lists[CONTAINERS].set(rows);
    let rows = a.images.iter().map(|i| Row { key: key_of(&i.name), cells: alloc::vec![t(short(&i.name)), s(i.size), t(&users(|c| c.image == i.name)), t(&i.id)] }).collect();
    a.lists[IMAGES].set(rows);
    let rows = a.volumes.iter().map(|v| Row { key: key_of(&v.name), cells: alloc::vec![t(&v.name), s(v.size), t(&users(|c| uses(c, &v.name)))] }).collect();
    a.lists[VOLUMES].set(rows);
    arrange();
    invalidate(a.client);
}

fn chosen<T>(page: usize, all: &'static [T], key: impl Fn(&T) -> u32) -> Option<&'static T> {
    let a = app();
    let k = (a.page == page).then(|| a.lists[page].selected)??;
    all.iter().find(|x| key(x) == k)
}

fn container() -> Option<&'static Container> {
    chosen(CONTAINERS, &app().containers, |c| c.id)
}

fn image() -> Option<&'static Image> {
    chosen(IMAGES, &app().images, |i| key_of(&i.name))
}

fn volume() -> Option<&'static Volume> {
    chosen(VOLUMES, &app().volumes, |v| key_of(&v.name))
}

/// Ask the kernel for the containers.
pub fn poll() {
    let a = app();
    if !a.ready {
        return;
    }
    let Some(new) = data::containers() else { return };
    if new == a.containers {
        return;
    }
    for c in &new {
        if a.containers.iter().find(|o| o.id == c.id).is_none_or(|o| o.state != c.state) {
            trace(format!("container {}: {}", c.name, c.state).as_bytes());
        }
    }
    for c in &a.containers {
        if !new.iter().any(|n| n.id == c.id) {
            trace(format!("container {}: gone", c.name).as_bytes());
        }
    }
    a.containers = new;
    show_rows();
}

/// Ask for the images and volumes.
fn ask_list() {
    let a = app();
    a.age = 0;
    if !a.jobs.iter().any(|j| j.list) {
        let mut j = Job::new("Looking".into(), alloc::vec![args(&["list"])]);
        j.list = true;
        begin(j);
    }
}

fn args(l: &[&str]) -> Vec<String> {
    l.iter().map(|s| s.to_string()).collect()
}

// ---- Work ----

fn begin(mut j: Job) {
    let a = app();
    a.last_key += 1;
    j.key = a.last_key;
    if !j.list {
        trace(format!("begin: {}", j.what).as_bytes());
    }
    if let Some(Err(rc)) = j.next(a.client) {
        // (Without CONTAINE.EXE it was said at the start.)
        if !j.list {
            message(a.frame, format!("CONTAINE.EXE could not be started (error {rc}).").as_bytes(), TITLE, MB_OK | MB_ERROR);
        }
        return;
    }
    a.jobs.push(j);
    show_rows();
}

/// One of a job's runs has ended.
fn ended(key: u32, code: u32) {
    let a = app();
    let Some(i) = a.jobs.iter().position(|j| j.key == key) else { return };
    if code == 0 {
        match a.jobs[i].next(a.client) {
            None => {}
            Some(Ok(())) => return,
            Some(Err(_)) => {}
        }
    }
    let j = a.jobs.remove(i);
    if j.list {
        match data::parse_list(&String::from_utf8_lossy(&j.out)) {
            Some((images, volumes)) => {
                if !a.ready || images != a.images || volumes != a.volumes {
                    trace(format!("list: {} images, {} volumes", images.len(), volumes.len()).as_bytes());
                }
                (a.images, a.volumes, a.ready) = (images, volumes, true);
            }
            None => trace(&[b"list failed: ", &j.last_line()[..]].concat()),
        }
        poll();
        show_rows();
        return;
    }
    if j.form && code == 0 {
        // (`run -d` says its number.) The new one is what comes next.
        a.lists[CONTAINERS].selected = parse_num(&j.last_line()).map(|n| n as u32);
        set_page(CONTAINERS);
    }
    trace(format!("end: {}: {}", j.what, if j.cancelled { "broken off".into() } else { code.to_string() }).as_bytes());
    poll();
    show_rows();
    ask_list();
    if code == 0 || j.cancelled {
        return;
    }
    let why = j.last_line();
    let why = why.strip_prefix(b"container: ").unwrap_or(&why);
    let t = [&ansi(&j.what)[..], b" did not work.\n\n", if why.is_empty() { b"CONTAINE.EXE ended without a reason." } else { why }].concat();
    message(a.frame, &t, TITLE, MB_OK | MB_ERROR);
    if j.form {
        new_container();
    }
}

/// Runs for the selected container.
fn for_container(what: &str, state: &'static str, runs: &[&[&str]]) {
    let Some(c) = container() else { return };
    let id = c.id.to_string();
    let runs = runs.iter().map(|r| r.iter().map(|w| if *w == "#" { id.clone() } else { w.to_string() }).collect()).collect();
    let mut j = Job::new(format!("{what} {}", c.name), runs);
    (j.id, j.state) = (c.id, state);
    begin(j);
}

fn new_container() {
    let a = app();
    if !dialogs::new_container() {
        return;
    }
    let f = &a.form;
    let name = if f.name.is_empty() { format!("a container of {}", f.image) } else { f.name.clone() };
    if f.terminal {
        trace(format!("terminal: {name}").as_bytes());
        let rc = job::session(&name, &f.args());
        if rc != 0 {
            message(a.frame, format!("The window could not be opened (error {rc}).").as_bytes(), TITLE, MB_OK | MB_ERROR);
        }
        return;
    }
    let mut j = Job::new(format!("Making {name}"), alloc::vec![f.args()]);
    (j.form, j.fetch) = (true, true);
    begin(j);
}

fn terminal() {
    let Some(c) = container() else { return };
    let Some(sh) = ["/bin/bash", "/bin/sh"].into_iter().find(|p| data::has_file(c.id, p)) else {
        message(app().frame, b"This container has no shell (/bin/sh), so there is nothing to type to.", TITLE, MB_OK | MB_INFORMATION);
        return;
    };
    trace(format!("terminal: {}", c.name).as_bytes());
    let rc = job::session(&c.name, &args(&["--window", "exec", "-it", &c.id.to_string(), sh]));
    if rc != 0 {
        message(app().frame, format!("The window could not be opened (error {rc}).").as_bytes(), TITLE, MB_OK | MB_ERROR);
    }
}

fn sure(t: &str) -> bool {
    message(app().frame, &[&t.split('\n').map(ansi).collect::<Vec<_>>().join(&b'\n')[..]].concat(), TITLE, MB_YESNO | MB_DEFBUTTON2 | MB_WARNING) == MBID_YES
}

fn refuse(what: &str, by: &str) {
    message(app().frame, &ansi(&format!("{what} is used by {by}. Remove that first.")), TITLE, MB_OK | MB_INFORMATION);
}

fn remove() {
    if let Some(c) = container() {
        let mut t = format!("Remove the container {}?\n\nThe files it has written go with it, except those in volumes with a name.", c.name);
        if c.active() {
            t += " It is running and is ended first.";
        }
        // (The menu's Selected may be another by now.)
        let id = c.id;
        if sure(&t) && container().is_some_and(|c| c.id == id) {
            for_container("Removing", "removing", &[&["rm", "-f", "#"]]);
        }
    } else if let Some(i) = image() {
        let by = users(|c| c.image == i.name);
        if !by.is_empty() {
            refuse(&format!("The image {}", short(&i.name)), &by);
        } else if sure(&format!("Remove the image {}?\n\nIt has to be fetched again when it is needed.", short(&i.name))) {
            begin(Job::new(format!("Removing the image {}", short(&i.name)), alloc::vec![args(&["rmi", &i.name])]));
        }
    } else if let Some(v) = volume() {
        let by = users(|c| uses(c, &v.name));
        if !by.is_empty() {
            refuse(&format!("The volume {}", v.name), &by);
        } else if sure(&format!("Remove the volume {}?\n\nEverything in it is deleted for good.", v.name)) {
            begin(Job::new(format!("Removing the volume {}", v.name), alloc::vec![args(&["volume", "rm", &v.name])]));
        }
    }
}

fn command(id: u16) {
    let a = app();
    if !can(id) {
        return;
    }
    match id {
        IDM_NEW => {
            // An image that is selected is the one meant.
            if let Some(i) = image() {
                let s = short(&i.name);
                if a.form.image != s {
                    a.form = dialogs::Form { image: s.into(), ..Default::default() };
                }
            }
            new_container();
        }
        IDM_GET => {
            if let Some(n) = dialogs::get_image() {
                let mut j = Job::new(format!("Getting {n}"), alloc::vec![args(&["pull", &n])]);
                j.fetch = true;
                begin(j);
            }
        }
        IDM_CANCEL => a.jobs.iter_mut().filter(|j| j.fetch).for_each(Job::kill),
        IDM_EXIT => {
            post(a.frame, WM_QUIT, 0, 0);
        }
        IDM_REFRESH => {
            poll();
            ask_list();
        }
        IDM_START => for_container("Starting", "starting", &[&["start", "#"]]),
        IDM_STOP => for_container("Stopping", "stopping", &[&["stop", "#"]]),
        IDM_AGAIN => for_container("Stopping and starting", "stopping", &[&["stop", "#"], &["start", "#"]]),
        IDM_KILL => {
            let Some(c) = container() else { return };
            let id = c.id;
            if sure(&format!("End {} at once?\n\nIts programs are not asked and lose what they have not saved.", c.name)) && container().is_some_and(|c| c.id == id) {
                for_container("Ending", "ending", &[&["kill", "#"]]);
            }
        }
        IDM_TERMINAL => terminal(),
        IDM_LOG => container().into_iter().for_each(dialogs::log),
        IDM_DETAILS => container().into_iter().for_each(dialogs::details),
        IDM_REMOVE => remove(),
        IDM_HELPINDEX => help_request(HM_HELP_INDEX),
        IDM_GENERALHELP => help_request(HM_EXT_HELP),
        IDM_USINGHELP => help_request(HM_DISPLAY_HELP),
        IDM_KEYSHELP => help_request(HM_KEYS_HELP),
        IDM_PRODUCT => product_info(a.frame, DLG_PRODUCT, b"Containers - Product Information", TITLE, &[b"rs2 (OS/2 Warp 4.52 compatible)", b"Linux containers, their images and volumes."]),
        x if (IDM_PAGE..IDM_PAGE + 3).contains(&x) => set_page((x - IDM_PAGE) as usize),
        x if x > IDM_RESTART && x <= IDM_RESTART + 4 => for_container("Changing", "changing", &[&["update", "--restart", POLICIES[(x - IDM_RESTART - 1) as usize].0, "#"]]),
        _ => {}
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

fn button_height() -> i32 {
    app().fh + 10
}

/// The list's area in the client window, scroll bars included.
fn body() -> RectL {
    let r = window_rect(app().client);
    let b = status_height() + button_height() + 9;
    RectL::new(4, b, (r.r - 4).max(8), (r.t - tab_height()).max(b + 8))
}

fn list_rect() -> RectL {
    let a = app();
    Bars::rect(&a.lists[a.page], &body(), line_height())
}

fn arrange() {
    let a = app();
    a.bars.arrange(&mut a.lists[a.page], &body(), line_height());
    let mut x = 6;
    for (&h, (page, id, _)) in a.buttons.iter().zip(BUTTONS) {
        let on = page == a.page;
        unsafe {
            if on {
                let s = window_pos(h);
                if (s.x, s.y) != (x, status_height() + 3) {
                    WinSetWindowPos(h, 0, x, status_height() + 3, 0, 0, SWP_MOVE);
                }
                x += s.cx + 6;
                let yes = can(id);
                if (WinIsWindowEnabled(h) != 0) != yes {
                    WinEnableWindow(h, yes as u32);
                }
            }
            if (WinIsWindowVisible(h) != 0) != on {
                WinShowWindow(h, on as u32);
            }
        }
    }
}

fn set_page(p: usize) {
    let a = app();
    a.page = p.min(VOLUMES);
    if a.ready && a.page != CONTAINERS {
        ask_list();
    }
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

fn status() -> Vec<u8> {
    let a = app();
    let mut work = a.jobs.iter().filter(|j| !j.list);
    if let Some(j) = work.next() {
        let mut t = ansi(&j.what);
        let l = j.last_line();
        if j.fetch && !l.is_empty() {
            t.extend_from_slice(b" - ");
            t.extend_from_slice(&l);
        }
        t.extend_from_slice(b"...");
        let more = work.count();
        if more > 0 {
            t.extend_from_slice(format!("  (and {more} more)").as_bytes());
        }
        return t;
    }
    if !a.ready {
        return b"Looking for containers...".to_vec();
    }
    let many = |n: usize, t: &str| format!("{n} {t}{}", if n == 1 { "" } else { "s" });
    let running = a.containers.iter().filter(|c| c.running()).count();
    let sum = |i: &mut dyn Iterator<Item = u64>| String::from_utf8_lossy(&data::size(i.sum())).into_owned();
    format!(
        "{}, {running} running     {}, {}     {}, {}",
        many(a.containers.len(), "container"),
        many(a.images.len(), "image"),
        sum(&mut a.images.iter().map(|i| i.size)),
        many(a.volumes.len(), "volume"),
        sum(&mut a.volumes.iter().map(|v| v.size)),
    )
    .into_bytes()
}

/// What an empty list says.
const EMPTY: [&[u8]; 3] = [
    b"No containers yet. \"New...\" makes one from an image.",
    b"No images yet. \"Get an image...\" fetches one.",
    b"No volumes yet. They are made with the containers that use them.",
];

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
    let lr = list_rect();
    let l = &a.lists[a.page];
    l.draw(hps, &lr, line_height(), a.desc, &c);
    if l.rows.is_empty() && a.ready {
        gpi::text_at(hps, lr.l + 12, lr.t - 3 * line_height(), EMPTY[a.page], c.text);
    }
    // Columns and rows cut at the edges reach past them: the margins are
    // drawn after the list.
    gpi::fill(hps, RectL::new(0, 0, r.l - 1, r.t), c.face);
    gpi::fill(hps, RectL::new(r.r + 1, 0, w, r.t), c.face);
    gpi::fill(hps, RectL::new(0, 0, w, r.b - 1), c.face);
    gpi::bevel(hps, RectL::new(r.l - 1, r.b - 1, r.r + 1, r.t), c.dark, c.light, 1);
    gpi::text_at(hps, 8, 3 + a.desc, &status(), c.text);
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
        // (Not for a click that missed a button.)
        Hit::Nothing if r.contains(x, y) => l.selected = None,
        Hit::Nothing => {}
    }
    arrange();
    invalidate(a.client);
}

/// Enter or a double-click: a container's details, a container of an image.
fn enter() {
    match app().page {
        CONTAINERS => command(IDM_DETAILS),
        IMAGES if image().is_some() => command(IDM_NEW),
        _ => {}
    }
}

fn char_key(mp1: u32, mp2: u32) -> bool {
    let a = app();
    let (fl, ch, vk) = (lo(mp1), lo(mp2) as u8, hi(mp2) as u16);
    if fl & KC_KEYUP != 0 {
        return false;
    }
    let mut done = false;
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
            VK_ENTER | VK_NEWLINE => {
                enter();
                return true;
            }
            _ => done = a.lists[a.page].key(vk, &list_rect(), line_height()),
        }
    }
    if !done && fl & KC_CHAR != 0 && fl & (KC_CTRL | KC_ALT) == 0 && ch > b' ' && a.lists[a.page].letter(ch) {
        a.lists[a.page].reveal(&list_rect(), line_height());
        done = true;
    }
    if done {
        arrange();
        invalidate(a.client);
    }
    done
}

extern "C" fn frame_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    let old: WndProc = unsafe { core::mem::transmute::<u32, WndProc>(FRAME_PROC) };
    if m == WM_ADJUSTWINDOWPOS && mp1 != 0 {
        let swp = unsafe { &mut *(mp1 as *mut Swp) };
        if swp.fl & SWP_SIZE != 0 && swp.fl & SWP_MINIMIZE == 0 {
            swp.cx = swp.cx.max(560);
            swp.cy = swp.cy.max(300);
        }
    }
    old(h, m, mp1, mp2)
}

extern "C" fn client_proc(hwnd: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    // (Messages of its creation: before there is anything to show.)
    if app().client == 0 {
        return unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) };
    }
    let a = app();
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBACKGROUND => 0,
        WM_TIMER if lo(mp1) == TIMER_ID => {
            poll();
            a.age += 1;
            if a.age >= LIST_SECS && (a.page != CONTAINERS || !a.ready) {
                ask_list();
            }
            0
        }
        job::WM_OUTPUT => {
            let out = *unsafe { Box::from_raw(mp2 as *mut Vec<u8>) };
            if let Some(j) = a.jobs.iter_mut().find(|j| j.key == mp1) {
                j.out.extend_from_slice(&out);
                if j.fetch {
                    let mut r = window_rect(hwnd);
                    r.t = status_height();
                    unsafe { WinInvalidateRect(hwnd, &r, 0) };
                }
            }
            0
        }
        job::WM_ENDED => {
            ended(mp1, mp2);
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
            let edge = matches!(a.lists[a.page].hit(&list_rect(), line_height(), x, y), Hit::Edge(_));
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
            let l = &mut a.lists[a.page];
            if let Hit::Row(i) = l.hit(&list_rect(), line_height(), x, y) {
                l.select(i);
                arrange();
                invalidate(hwnd);
                popup(x, y);
            }
            1
        }
        WM_VSCROLL | WM_HSCROLL => {
            Bars::scroll(&mut a.lists[a.page], &body(), line_height(), msg == WM_VSCROLL, hi(mp2), lo(mp2) as i32);
            arrange();
            invalidate(hwnd);
            0
        }
        WM_SIZE => {
            arrange();
            invalidate(hwnd);
            0
        }
        HM_QUERY_KEYS_HELP => PANEL_KEYS as u32,
        _ => unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) },
    }
}
