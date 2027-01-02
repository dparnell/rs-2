//! CAMERA.EXE: shows a webcam's picture and takes photographs with it
//! (docs/CAMERA.md). rs2's own; OS/2 has none.
//!
//! The cameras are USBCAM.KMD's, through `\DEV\CAMERA$` (cam.rs); a thread
//! gets the pictures (worker.rs). Space or the round button takes one, as a
//! JPEG file in `\PICTURES` of the start-up drive or another folder. The
//! camera, size, folder and window position are kept in OS2.INI
//! (application `CAMERA`).
//!
//! `CAMERA /SNAP file` takes one photograph without a window and ends (1
//! if it could not); `/SELFTEST` checks driver and program with any camera,
//! and the pictures themselves with the one xtask gives QEMU
//! (`--usb-camera`): PASS/FAIL lines on the serial port and "camera
//! selftest done: N failure(s)".

#![no_std]
#![no_main]

extern crate alloc;

mod cam;
mod dialogs;
mod photo;
mod selftest;
mod worker;

use alloc::string::String;
use alloc::vec::Vec;

use pmkit::help::{Help, HelpWindow};
use pmkit::*;

use worker::{shared, State, Want, WM_CHANGED, WM_PICTURE};

os2::entry!(main);

const IDM_PICTURE: u16 = 100;
const IDM_TAKE: u16 = 101;
const IDM_COPY: u16 = 102;
const IDM_FOLDER: u16 = 103;
const IDM_OPEN: u16 = 104;
const IDM_EXIT: u16 = 105;
const IDM_CAMERA: u16 = 200;
const IDM_CHOOSE: u16 = 201;
const IDM_SETTINGS: u16 = 202;
const IDM_MIRROR: u16 = 203;
const IDM_HELP: u16 = 400;
const IDM_HELPINDEX: u16 = 401;
const IDM_GENERALHELP: u16 = 402;
const IDM_USINGHELP: u16 = 403;
const IDM_KEYSHELP: u16 = 404;
const IDM_PRODUCT: u16 = 405;

const DLG_PRODUCT: u16 = 504;

const PANEL_GENERAL: u16 = 1;
const PANEL_KEYS: u16 = 2;
const PANEL_TAKE: u16 = 3;
const PANEL_CHOOSE: u16 = 4;
const PANEL_SETTINGS: u16 = 5;
const PANEL_FOLDER: u16 = 6;

const FRAME_ID: u32 = 300;
const TIMER_ID: u32 = 1;
pub const TITLE: &[u8] = b"Camera";
const HELP_FILE: &[u8] = b"CAMERA.HLP";
const INI_APP: &[u8] = b"CAMERA";

/// The bar at the bottom, and the round button's radius.
const BAR: i32 = 52;
const ROUND: i32 = 19;
const BLACK: i32 = 0;
const WHITE: i32 = 0xffffff;
const RED: i32 = 0xd02020;

pub struct App {
    hab: u32,
    pub frame: u32,
    client: u32,
    menu: u32,
    help: Option<&'static mut Help>,
    pub folder: Vec<u8>,
    /// What the bar says until the timer ends it.
    notice: Option<Vec<u8>>,
    /// The round button is held down.
    pressed: bool,
}

static mut APP: App = App { hab: 0, frame: 0, client: 0, menu: 0, help: None, folder: Vec::new(), notice: None, pressed: false };

pub fn app() -> &'static mut App {
    unsafe { &mut *core::ptr::addr_of_mut!(APP) }
}

pub fn trace(s: &[u8]) {
    pmkit::trace("camera", s);
}

fn main(s: &os2::Startup) -> u32 {
    let a = app();
    a.hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(a.hab, 0) };
    if hmq == 0 {
        return 1;
    }
    let args = words(s.args());
    let rc = match args.first() {
        Some(w) if w.eq_ignore_ascii_case(b"/SELFTEST") => selftest::run(),
        Some(w) if w.eq_ignore_ascii_case(b"/SNAP") => match args.get(1).map(|f| snap(f)) {
            Some(Ok(())) => 0,
            _ => 1,
        },
        _ => window(),
    };
    unsafe {
        WinDestroyMsgQueue(hmq);
        WinTerminate(a.hab);
    }
    rc
}

/// `/SNAP`: one photograph into `file`.
fn snap(file: &[u8]) -> Result<(), u32> {
    let d = cam::Driver::open()?;
    let c = d.cameras().into_iter().next().ok_or(camera::device::ERROR_GONE)?;
    let modes = d.modes(c.camera);
    let (v, mode) = d.start(c.camera, cam::usual(&modes).ok_or(camera::device::ERROR_NOT_SUPPORTED)?)?;
    // The tenth: a camera needs a moment to get the light right.
    let take = || -> Result<Vec<u8>, u32> {
        let (mut n, mut raw) = (0, Vec::new());
        loop {
            let p = d.wait(v, n, 2000)?;
            n = p.number;
            if n >= 10 && d.read(v, &p, &mut raw).is_ok() {
                return Ok(raw);
            }
        }
    };
    let r = take();
    d.stop(v);
    let data = photo::file(&mode, &r?).ok_or(13u32)?;
    write_file(file, &data)
}

// ---- The window ----

fn window() -> u32 {
    let a = app();
    let want = load_settings();
    let fcf = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST | FCF_NOBYTEALIGN;
    let (frame, client) = std_window(a.hab, b"rs2 Camera", client_proc, CS_SIZEREDRAW, 0, fcf, TITLE, FRAME_ID);
    if frame == 0 {
        return 1;
    }
    a.frame = frame;
    a.client = client;
    a.menu = set_menu(frame, &menu_bar());
    let acc = [(AF_VIRTUALKEY, VK_SPACE, IDM_TAKE), (AF_CHAR, b' ' as u16, IDM_TAKE), (AF_VIRTUALKEY | AF_CONTROL, VK_INSERT, IDM_COPY), (AF_VIRTUALKEY, VK_F3, IDM_EXIT)];
    set_accels(a.hab, frame, &acc);
    a.help = create_help();
    let tid = worker::start(client, want);
    let (sw, sh) = screen();
    show_at_saved(a.hab, frame, INI_APP, b"WINDOWPOS", Some(((sw / 2).clamp(480, 1000), (sh * 3 / 5).clamp(420, 800))));
    unsafe { WinSetFocus(HWND_DESKTOP, client) };
    message_loop(a.hab);
    save_position(frame, INI_APP, b"WINDOWPOS");
    save_settings();
    worker::stop(tid);
    unsafe {
        if let Some(h) = a.help.as_mut() {
            h.destroy(frame);
        }
        WinDestroyWindow(frame);
    }
    0
}

fn load_settings() -> Want {
    let a = app();
    a.folder = ini::read_str(INI_APP, b"FOLDER").filter(|f| !f.is_empty()).unwrap_or_else(photo::usual_folder);
    let n = |k: &[u8]| ini::read_u32(INI_APP, k).unwrap_or(0);
    Want { camera: ini::read_str(INI_APP, b"NAME").unwrap_or_default(), nth: n(b"NTH") as usize, mode: (n(b"FORMAT"), n(b"WIDTH"), n(b"HEIGHT")), mirror: n(b"MIRROR") != 0 }
}

fn save_settings() {
    let w = shared().want.clone();
    if app().folder == photo::usual_folder() {
        ini::delete(INI_APP, b"FOLDER");
    } else {
        ini::write_str(INI_APP, b"FOLDER", &app().folder);
    }
    ini::write_str(INI_APP, b"NAME", &w.camera);
    for (k, v) in [(&b"NTH"[..], w.nth as u32), (b"FORMAT", w.mode.0), (b"WIDTH", w.mode.1), (b"HEIGHT", w.mode.2), (b"MIRROR", w.mirror as u32)] {
        ini::write_u32(INI_APP, k, v);
    }
}

fn menu_bar() -> Vec<Menu<'static>> {
    alloc::vec![
        Menu::Sub(
            IDM_PICTURE,
            b"~Picture",
            alloc::vec![
                Menu::Item(IDM_TAKE, b"~Take a picture\tSpace"),
                Menu::Item(IDM_COPY, b"~Copy\tCtrl+Insert"),
                Menu::Sep,
                Menu::Item(IDM_OPEN, b"~Open the folder"),
                Menu::Item(IDM_FOLDER, b"~Folder for pictures..."),
                Menu::Sep,
                Menu::Item(IDM_EXIT, b"E~xit\tF3"),
            ]
        ),
        Menu::Sub(
            IDM_CAMERA,
            b"~Camera",
            alloc::vec![Menu::Item(IDM_CHOOSE, b"~Camera and picture size..."), Menu::Item(IDM_SETTINGS, b"~Settings..."), Menu::Sep, Menu::Item(IDM_MIRROR, b"~Mirror image")]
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

fn create_help() -> Option<&'static mut Help> {
    const ITEMS: &[(u16, u16)] = &[
        (IDM_TAKE, PANEL_TAKE),
        (IDM_COPY, PANEL_TAKE),
        (IDM_OPEN, PANEL_FOLDER),
        (IDM_FOLDER, PANEL_FOLDER),
        (IDM_CHOOSE, PANEL_CHOOSE),
        (IDM_SETTINGS, PANEL_SETTINGS),
        (IDM_MIRROR, PANEL_TAKE),
    ];
    let a = app();
    Help::create(
        a.hab,
        a.frame,
        HELP_FILE,
        b"Camera Help",
        &[
            HelpWindow { id: FRAME_ID as u16, ext: PANEL_GENERAL, items: ITEMS },
            HelpWindow { id: dialogs::DLG_CHOOSE, ext: PANEL_CHOOSE, items: &[(1, PANEL_CHOOSE), (2, PANEL_CHOOSE)] },
            HelpWindow { id: dialogs::DLG_SETTINGS, ext: PANEL_SETTINGS, items: &[(1, PANEL_SETTINGS), (2, PANEL_SETTINGS)] },
            HelpWindow { id: dialogs::DLG_FOLDER, ext: PANEL_FOLDER, items: &[(1, PANEL_FOLDER), (2, PANEL_FOLDER)] },
            HelpWindow { id: DLG_PRODUCT, ext: PANEL_GENERAL, items: &[(1, PANEL_GENERAL)] },
        ],
    )
}

fn help_request(msg: u32) {
    let a = app();
    pmkit::help::request(a.help.as_deref(), a.frame, HELP_FILE, TITLE, msg, 0, 0);
}

/// Where a picture of w x h goes: as large as fits above the bar.
fn place(r: &RectL, w: i32, h: i32) -> RectL {
    let (rw, rh) = (r.width().max(1), (r.height() - BAR).max(1));
    let (cx, cy) = if w * rh > h * rw { (rw, h * rw / w) } else { (w * rh / h, rh) };
    let (x, y) = ((rw - cx) / 2, BAR + (rh - cy) / 2);
    RectL::new(x, y, x + cx, y + cy)
}

fn show_picture(hps: u32) -> Option<RectL> {
    let g = shared();
    if g.state != State::On || g.bgr.is_empty() {
        return None;
    }
    let (w, h) = (g.width as i32, g.height as i32);
    let p = place(&window_rect(app().client), w, h);
    gpi::draw_rgb(hps, &g.bgr, w, h, p.l, p.b, p.width(), p.height());
    Some(p)
}

fn bar_text() -> String {
    let g = shared();
    match (g.state, &g.current, &g.mode) {
        (State::On, Some(c), Some(m)) => {
            let mut t = alloc::format!("{}   {} x {}", c.name, m.width, m.height);
            if g.rate > 0 {
                t += &alloc::format!("   {} pictures a second", dialogs::rate(g.rate));
            }
            t
        }
        _ => String::new(),
    }
}

/// What the window says when there is no picture.
fn why() -> Vec<u8> {
    let g = shared();
    let name = g.current.as_ref().map_or("The camera", |c| &c.name);
    match g.state {
        State::Looking | State::On => b"Starting the camera...".to_vec(),
        State::NoDriver => b"The driver for cameras, USBCAM.KMD, is not loaded.".to_vec(),
        State::NoCamera => b"There is no camera. Connect one, and it is shown here.".to_vec(),
        State::Busy => alloc::format!("{name} cannot start: another camera in the same housing is on, or the USB connection is full.").into_bytes(),
        State::Failed(e) => alloc::format!("{name} does not work (error {e}).").into_bytes(),
    }
}

fn round_center() -> (i32, i32) {
    (window_rect(app().client).width() - ROUND - 12, BAR / 2)
}

fn draw_bar(hps: u32) {
    let a = app();
    let r = RectL::new(0, 0, window_rect(a.client).width(), BAR);
    let face = unsafe { WinQuerySysColor(HWND_DESKTOP, SYSCLR_BUTTONMIDDLE, 0) };
    gpi::fill(hps, r, face);
    let (x, y) = round_center();
    let circle = |d: i32, c: i32| gpi::ellipse(hps, RectL::new(x - d, y - d, x + d, y + d), c);
    circle(ROUND, 0x606060);
    circle(ROUND - 2, WHITE);
    let on = shared().state == State::On;
    circle(ROUND - if a.pressed { 7 } else { 4 }, if on { RED } else { 0xa0a0a0 });
    let text = match &a.notice {
        Some(n) => n.clone(),
        None => bar_text().into_bytes(),
    };
    let tr = RectL::new(8, 0, x - ROUND - 8, BAR);
    if tr.r > tr.l + 40 {
        gpi::draw_text(hps, tr, &text, BLACK, face, DT_LEFT | DT_VCENTER);
    }
}

fn paint(hwnd: u32) {
    let mut upd = RectL::default();
    unsafe {
        let hps = WinBeginPaint(hwnd, 0, &mut upd);
        gpi::rgb_mode(hps);
        let r = window_rect(hwnd);
        let all = RectL::new(0, BAR, r.r, r.t);
        match show_picture(hps) {
            Some(p) => {
                // Black around it.
                for b in [RectL::new(0, BAR, p.l, r.t), RectL::new(p.r, BAR, r.r, r.t), RectL::new(p.l, BAR, p.r, p.b), RectL::new(p.l, p.t, p.r, r.t)] {
                    if b.r > b.l && b.t > b.b {
                        gpi::fill(hps, b, BLACK);
                    }
                }
            }
            None => {
                gpi::fill(hps, all, BLACK);
                let t = RectL::new(20, BAR, r.r - 20, BAR + (r.t - BAR) / 2 + 20);
                gpi::draw_text(hps, t, &why(), WHITE, BLACK, DT_CENTER | DT_TOP | DT_WORDBREAK);
            }
        }
        draw_bar(hps);
        WinEndPaint(hps);
    }
}

/// Draw one part now.
fn redraw(draw: impl FnOnce(u32)) {
    let a = app();
    unsafe {
        let hps = WinGetPS(a.client);
        gpi::rgb_mode(hps);
        draw(hps);
        WinReleasePS(hps);
    }
}

fn notice(t: Vec<u8>) {
    let a = app();
    a.notice = Some(t);
    unsafe { WinStartTimer(a.hab, a.client, TIMER_ID, 4000) };
    redraw(draw_bar);
}

/// The picture shown now: its mode and bytes.
fn current() -> Option<(camera::device::Mode, Vec<u8>)> {
    let g = shared();
    if g.state != State::On || g.raw.is_empty() {
        return None;
    }
    Some((g.mode.clone()?, g.raw.clone()))
}

fn take() {
    let a = app();
    let Some((mode, raw)) = current() else {
        unsafe { WinAlarm(HWND_DESKTOP, 0) };
        return;
    };
    match photo::save(&a.folder, &mode, &raw) {
        Ok(path) => notice([&b"Saved as "[..], &path].concat()),
        Err(rc) => {
            let t = [&b"The picture could not be saved in "[..], &a.folder, alloc::format!(" (error {rc}).").as_bytes()].concat();
            message(a.frame, &t, TITLE, MB_OK | MB_ERROR);
        }
    }
}

fn copy() {
    let a = app();
    let (bgr, w, h) = {
        let g = shared();
        if g.state != State::On {
            return;
        }
        (g.bgr.clone(), g.width, g.height)
    };
    let ok = photo::copy(a.hab, a.client, &bgr, w, h);
    notice(if ok { b"The picture is on the clipboard.".to_vec() } else { b"The picture could not be copied.".to_vec() });
}

fn open_folder() {
    let a = app();
    let p = z(&a.folder);
    unsafe { os2::DosCreateDir(p.as_ptr(), core::ptr::null_mut()) };
    let h = unsafe { WinQueryObject(p.as_ptr()) };
    if h == 0 || unsafe { WinOpenObject(h, 0, 1) } == 0 {
        message(a.frame, &[&b"The folder "[..], &a.folder, b" could not be opened."].concat(), TITLE, MB_OK | MB_ERROR);
    }
}

unsafe extern "C" {
    #[link_name = "PMWP.252"]
    fn WinQueryObject(id: *const u8) -> u32;
    #[link_name = "PMWP.286"]
    fn WinOpenObject(h: u32, view: u32, flag: u32) -> u32;
}

fn command(id: u16) {
    let a = app();
    match id {
        IDM_TAKE => take(),
        IDM_COPY => copy(),
        IDM_FOLDER => dialogs::folder(),
        IDM_OPEN => open_folder(),
        IDM_EXIT => {
            post(a.frame, WM_QUIT, 0, 0);
        }
        IDM_CHOOSE => dialogs::choose(),
        IDM_SETTINGS => dialogs::camera_settings(),
        IDM_MIRROR => {
            let mut g = shared();
            g.want.mirror = !g.want.mirror;
        }
        IDM_HELPINDEX => help_request(HM_HELP_INDEX),
        IDM_GENERALHELP => help_request(HM_EXT_HELP),
        IDM_USINGHELP => help_request(HM_DISPLAY_HELP),
        IDM_KEYSHELP => help_request(HM_KEYS_HELP),
        IDM_PRODUCT => product_info(a.frame, DLG_PRODUCT, b"Camera - Product Information", b"Camera", &[b"rs2 (OS/2 Warp 4.52 compatible)", b"Shows a webcam's picture and takes photographs."]),
        _ => {}
    }
}

fn update_menu() {
    let a = app();
    let g = shared();
    let (on, any, mirror) = (g.state == State::On, g.current.is_some(), g.want.mirror);
    drop(g);
    for id in [IDM_TAKE, IDM_COPY] {
        menu_enable(a.menu, id, on);
    }
    for id in [IDM_CHOOSE, IDM_SETTINGS] {
        menu_enable(a.menu, id, any);
    }
    menu_check(a.menu, IDM_MIRROR, mirror);
}

/// The round button follows the mouse.
fn press(x: i32, y: i32, down: bool) {
    let a = app();
    let (cx, cy) = round_center();
    let over = (x - cx) * (x - cx) + (y - cy) * (y - cy) <= ROUND * ROUND;
    let new = down && over;
    if new != a.pressed {
        a.pressed = new;
        redraw(draw_bar);
    }
}

extern "C" fn client_proc(hwnd: u32, msg: u32, mp1: u32, mp2: u32) -> u32 {
    let a = app();
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBACKGROUND => 0,
        WM_PICTURE => {
            // What has to be painted comes first: PM asks for it only when
            // no messages wait, and large pictures can follow each other
            // without a gap. (For the same reason the next one is asked for
            // after this one is drawn.)
            unsafe {
                WinUpdateWindow(a.frame);
                WinUpdateWindow(hwnd);
            }
            redraw(|hps| {
                show_picture(hps);
            });
            worker::seen();
            0
        }
        WM_CHANGED => {
            // All of it when a picture comes or goes, else the bar.
            static mut SHOWN: (bool, u32, u32) = (false, 0, 0);
            let now = {
                let g = shared();
                (g.state == State::On, g.width, g.height)
            };
            if now.0 && unsafe { SHOWN } == now {
                redraw(draw_bar);
            } else {
                unsafe { SHOWN = now };
                invalidate(hwnd);
            }
            0
        }
        WM_TIMER if lo(mp1) == TIMER_ID => {
            unsafe { WinStopTimer(a.hab, hwnd, TIMER_ID) };
            a.notice = None;
            redraw(draw_bar);
            0
        }
        WM_COMMAND => {
            command(lo(mp1) as u16);
            0
        }
        WM_INITMENU => {
            update_menu();
            0
        }
        WM_BUTTON1DOWN | WM_BUTTON1DBLCLK => {
            unsafe { WinSetFocus(HWND_DESKTOP, hwnd) };
            let (x, y) = mouse_xy(mp1);
            press(x, y, true);
            if a.pressed {
                unsafe { WinSetCapture(HWND_DESKTOP, hwnd) };
            }
            1
        }
        WM_MOUSEMOVE => {
            if unsafe { WinQueryCapture(HWND_DESKTOP) } == hwnd {
                let (x, y) = mouse_xy(mp1);
                press(x, y, true);
            }
            unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) }
        }
        WM_BUTTON1UP => {
            if unsafe { WinQueryCapture(HWND_DESKTOP) } == hwnd {
                unsafe { WinSetCapture(HWND_DESKTOP, 0) };
                if a.pressed {
                    press(0, 0, false);
                    take();
                }
            }
            1
        }
        WM_SIZE => {
            invalidate(hwnd);
            0
        }
        HM_QUERY_KEYS_HELP => PANEL_KEYS as u32,
        HM_ERROR => {
            trace(alloc::format!("help error {mp1:#x}").as_bytes());
            0
        }
        _ => unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) },
    }
}
