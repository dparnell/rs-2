//! The dialogs: a new container, an image to get, and the windows that show
//! a container's output and details.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use pmkit::*;

use crate::data::{self, ansi, Container};
use crate::{app, POLICIES, TITLE};

pub const DLG_NEW: u16 = 501;
pub const DLG_GET: u16 = 502;
pub const DLG_LOG: u16 = 503;
pub const DLG_DETAILS: u16 = 504;

pub const ID_IMAGE: u32 = 510;
const ID_HINT: u32 = 511;
pub const ID_NAME: u32 = 512;
const ID_COMMAND: u32 = 513;
pub const ID_PORTS: u32 = 514;
const ID_VOLUMES: u32 = 515;
const ID_ENV: u32 = 516;
const ID_RESTART: u32 = 517;
const ID_TERMINAL: u32 = 518;
const ID_REMOVE: u32 = 519;
const ID_TEXT: u32 = 520;
const ID_FOLLOW: u32 = 521;
const ID_REFRESH: u32 = 522;

const TID_LOG: u32 = 2;
/// As much of a container's output as the window shows (its end).
const LOG_SHOWN: usize = 48 << 10;

fn string(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim().to_string()
}

// ---- A new container ----

/// What was last typed: there again when it did not work.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Form {
    pub image: String,
    pub name: String,
    pub command: String,
    pub ports: String,
    pub volumes: String,
    pub env: String,
    pub restart: usize,
    pub terminal: bool,
    pub remove: bool,
}

fn parts(s: &str) -> impl Iterator<Item = &str> {
    s.split([' ', ',', ';']).filter(|p| !p.is_empty())
}

fn port_ok(p: &str) -> bool {
    let p = p.strip_suffix("/tcp").or(p.strip_suffix("/udp")).unwrap_or(p);
    let n: Vec<&str> = p.split(':').collect();
    n.len() <= 2 && n.iter().all(|n| n.parse::<u16>().is_ok_and(|n| n != 0))
}

fn volume_ok(v: &str) -> bool {
    v.split_once(':').is_some_and(|(n, p)| !n.is_empty() && !n.contains(['/', '\\']) && p.len() > 1 && p.starts_with('/'))
}

impl Form {
    /// What is wrong: the field and why.
    pub fn check(&self) -> Result<(), (u32, String)> {
        if self.image.is_empty() {
            return Err((ID_IMAGE, "Type or choose the image the container is to be made from.".into()));
        }
        if self.image.contains(' ') || self.image.starts_with('-') {
            return Err((ID_IMAGE, format!("\"{}\" cannot be an image's name.", self.image)));
        }
        if let Some(c) = self.name.chars().find(|c| !(c.is_ascii_alphanumeric() || "_.-".contains(*c))).or(self.name.chars().next().filter(|c| *c == '-')) {
            return Err((ID_NAME, format!("A name can have letters, digits, _, . and - (not first), no \"{c}\".")));
        }
        if let Some(p) = parts(&self.ports).find(|p| !port_ok(p)) {
            return Err((ID_PORTS, format!("\"{p}\" is not a port. Write the computer's port, a colon and the container's: 8080:80")));
        }
        if let Some(v) = parts(&self.volumes).find(|v| !volume_ok(v)) {
            return Err((ID_VOLUMES, format!("\"{v}\" is not a volume. Write its name, a colon and the directory in the container: data:/var/lib/data")));
        }
        if let Some(e) = self.env.lines().map(str::trim).find(|e| !e.is_empty() && e.find('=').is_none_or(|i| i == 0)) {
            return Err((ID_ENV, format!("\"{e}\" is not a variable. Write NAME=value, one on each line.")));
        }
        if self.remove && self.restart != 0 {
            return Err((ID_REMOVE, "A container that is removed when it ends cannot be started again.".into()));
        }
        Ok(())
    }

    /// The arguments for CONTAINE.EXE.
    pub fn args(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        let mut add = |a: &str| v.push(a.to_string());
        if self.terminal {
            add("--window");
        }
        add("run");
        add(if self.terminal { "-it" } else { "-d" });
        if self.remove {
            add("--rm");
        }
        if !self.name.is_empty() {
            add("--name");
            add(&self.name);
        }
        if self.restart != 0 {
            add("--restart");
            add(POLICIES[self.restart].0);
        }
        for p in parts(&self.ports) {
            add("-p");
            add(p);
        }
        for p in parts(&self.volumes) {
            add("-v");
            add(p);
        }
        for e in self.env.lines().map(str::trim).filter(|e| !e.is_empty()) {
            add("-e");
            add(e);
        }
        add(&self.image);
        for w in words(self.command.as_bytes()) {
            add(&String::from_utf8_lossy(&w));
        }
        v
    }
}

fn text_of(h: u32, id: u32) -> String {
    let w = item(h, id);
    let mut b = alloc::vec![0u8; 16384];
    let n = unsafe { WinQueryWindowText(w, b.len() as i32, b.as_mut_ptr()) }.max(0) as usize;
    b.truncate(n);
    string(&b)
}

/// Under the image: what it says of itself, or that it is fetched first.
fn hint(h: u32) {
    let t = string(&item_text(h, ID_IMAGE));
    let known = |i: &&data::Image| data::short(&i.name) == t || i.name == t || data::short(&i.name).strip_suffix(":latest") == Some(&t[..]);
    let s = match app().images.iter().find(known) {
        _ if t.is_empty() => String::new(),
        None => "This image is not here yet; it is fetched first.".into(),
        Some(i) => {
            let ports = i.ports.replace("/tcp", "");
            let mut s = Vec::new();
            if !ports.is_empty() {
                s.push(format!("Port: {ports}"));
            }
            if !i.volumes.is_empty() {
                s.push(format!("Keeps its data in: {}", i.volumes));
            }
            s.join("    ")
        }
    };
    if window_text(item(h, ID_HINT)) != ansi(&s) {
        set_item_text(h, ID_HINT, &ansi(&s));
    }
}

extern "C" fn new_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    let f = &mut app().form;
    match m {
        WM_INITDLG => {
            for id in [ID_IMAGE, ID_COMMAND, ID_PORTS, ID_VOLUMES] {
                dlg_msg(h, id, EM_SETTEXTLIMIT, 1000, 0);
            }
            dlg_msg(h, ID_NAME, EM_SETTEXTLIMIT, 63, 0);
            dlg_msg(h, ID_ENV, MLM_SETTEXTLIMIT, 16000, 0);
            for i in &app().images {
                lb_add(h, ID_IMAGE, &ansi(data::short(&i.name)));
            }
            for p in POLICIES {
                lb_add(h, ID_RESTART, p.1);
            }
            for (id, t) in [(ID_IMAGE, &f.image), (ID_NAME, &f.name), (ID_COMMAND, &f.command), (ID_PORTS, &f.ports), (ID_VOLUMES, &f.volumes), (ID_ENV, &f.env)] {
                set_item_text(h, id, t.as_bytes());
            }
            dlg_msg(h, ID_RESTART, LM_SELECTITEM, f.restart as u32, 1);
            set_check(h, ID_TERMINAL, f.terminal);
            set_check(h, ID_REMOVE, f.remove);
            hint(h);
            unsafe { WinSetFocus(HWND_DESKTOP, item(h, if f.image.is_empty() { ID_IMAGE } else { ID_NAME })) };
            1
        }
        WM_CONTROL if lo(mp1) == ID_IMAGE => {
            hint(h);
            0
        }
        WM_COMMAND => {
            let id = lo(mp1);
            if id == DID_OK || id == DID_CANCEL {
                let r = dlg_msg(h, ID_RESTART, LM_QUERYSELECTION, LIT_FIRST, 0) as usize;
                *f = Form {
                    image: text_of(h, ID_IMAGE),
                    name: text_of(h, ID_NAME),
                    command: text_of(h, ID_COMMAND),
                    ports: text_of(h, ID_PORTS),
                    volumes: text_of(h, ID_VOLUMES),
                    env: text_of(h, ID_ENV),
                    restart: if r < POLICIES.len() { r } else { 0 },
                    terminal: checked(h, ID_TERMINAL),
                    remove: checked(h, ID_REMOVE),
                };
                if id == DID_OK {
                    if let Err((field, why)) = f.check() {
                        message(h, &ansi(&why), TITLE, MB_OK | MB_WARNING);
                        unsafe { WinSetFocus(HWND_DESKTOP, item(h, field)) };
                        if field != ID_ENV {
                            dlg_msg(h, field, EM_SETSEL, mp(0, 1000), 0);
                        }
                        return 0;
                    }
                }
                unsafe { WinDismissDlg(h, id) };
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

/// Ask for a new container; true: `app().form` is to be made.
pub fn new_container() -> bool {
    let l = DT_LEFT | DT_VCENTER;
    const X: i16 = 112;
    const W: i16 = 190;
    let row = |t: &[u8], y: i16| label(t, (8, y, X - 12, 9), l);
    let mut image = item_box((X, 150, W, 72), ID_IMAGE);
    image.style |= WS_TABSTOP;
    let tpl = template(
        dialog_frame(b"New Container", DLG_NEW, 312, 230),
        alloc::vec![
            row(b"Image:", 210),
            image,
            text_id(b"", (X, 196, W, 9), ID_HINT, l),
            row(b"Name:", 180),
            entry((X + 1, 181, W - 2, 8), ID_NAME, 0),
            row(b"Command (if not the image's):", 164),
            entry((X + 1, 165, W - 2, 8), ID_COMMAND, 0),
            row(b"Ports (outside:inside):", 148),
            entry((X + 1, 149, W - 2, 8), ID_PORTS, 0),
            row(b"Volumes (name:/directory):", 132),
            entry((X + 1, 133, W - 2, 8), ID_VOLUMES, 0),
            row(b"Variables (NAME=value,", 116),
            row(b"one on each line):", 107),
            tpl::item(WC_MLE, b"", WS_VISIBLE | WS_TABSTOP | MLS_BORDER | MLS_VSCROLL | MLS_HSCROLL, (X, 76, W, 50), ID_ENV as u16),
            row(b"Start it again:", 59),
            drop_list((X, 10, W, 60), ID_RESTART),
            check_box(b"In a ~terminal window, to type to it", (8, 42, 290, 10), ID_TERMINAL),
            check_box(b"~Remove it when it ends", (8, 29, 290, 10), ID_REMOVE),
            button(b"Create", (8, 7, 46), DID_OK, BS_DEFAULT),
            button(b"Cancel", (60, 7, 46), DID_CANCEL, 0),
            help_button((112, 7, 46), 0x3f5),
        ],
    );
    run_dialog(app().frame, new_proc, &tpl, 0) == DID_OK
}

/// An entry field with a list to choose from.
fn item_box(r: (i16, i16, i16, i16), id: u32) -> Item {
    tpl::item(WC_COMBOBOX, b"", WS_VISIBLE | CBS_DROPDOWN, r, id as u16)
}

// ---- An image to get ----

static mut WANTED: String = String::new();

extern "C" fn get_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            dlg_msg(h, ID_IMAGE, EM_SETTEXTLIMIT, 250, 0);
            unsafe { WinSetFocus(HWND_DESKTOP, item(h, ID_IMAGE)) };
            1
        }
        WM_COMMAND => {
            let id = lo(mp1);
            if id == DID_OK {
                let t = text_of(h, ID_IMAGE);
                if t.is_empty() || t.contains(' ') || t.starts_with('-') {
                    message(h, b"Type the image's name, for example postgres:18-alpine", TITLE, MB_OK | MB_WARNING);
                    return 0;
                }
                unsafe { *core::ptr::addr_of_mut!(WANTED) = t };
            }
            if id == DID_OK || id == DID_CANCEL {
                unsafe { WinDismissDlg(h, id) };
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

/// Ask which image to get.
pub fn get_image() -> Option<String> {
    let tpl = template(
        dialog_frame(b"Get an Image", DLG_GET, 250, 74),
        alloc::vec![
            label(b"Name of the image:", (10, 58, 230, 9), DT_LEFT),
            entry((12, 46, 224, 8), ID_IMAGE, 0),
            label(b"From Docker Hub, or HOST/NAME from another registry.", (10, 29, 230, 9), DT_LEFT),
            button(b"Get", (10, 7, 46), DID_OK, BS_DEFAULT),
            button(b"Cancel", (62, 7, 46), DID_CANCEL, 0),
            help_button((114, 7, 46), 0x3f5),
        ],
    );
    (run_dialog(app().frame, get_proc, &tpl, 0) == DID_OK).then(|| unsafe { core::mem::take(&mut *core::ptr::addr_of_mut!(WANTED)) })
}

// ---- What a container wrote ----

struct Log {
    id: u32,
    next: u64,
    /// The end of what it wrote, as it came.
    out: Vec<u8>,
}

static mut LOG: Log = Log { id: 0, next: 0, out: Vec::new() };

/// Take what is new; show the end of it all.
fn read_log(h: u32, first: bool) {
    let l = unsafe { &mut *core::ptr::addr_of_mut!(LOG) };
    let mut new = first;
    while let Some((next, out)) = data::log(l.id, l.next) {
        l.next = next;
        if out.is_empty() {
            break;
        }
        new = true;
        l.out.extend_from_slice(&out);
        if l.out.len() > 2 * LOG_SHOWN {
            let cut = l.out.len() - LOG_SHOWN;
            let cut = l.out[cut..].iter().position(|&c| c == b'\n').map_or(cut, |i| cut + i + 1);
            l.out.drain(..cut);
        }
    }
    if !new {
        return;
    }
    let mut t = data::plain(&l.out);
    if t.len() > LOG_SHOWN {
        t.drain(..t.len() - LOG_SHOWN);
    }
    if t.is_empty() {
        t = b"(It has written nothing yet.)".to_vec();
    }
    dlg_msg(h, ID_TEXT, MLM_DISABLEREFRESH, 0, 0);
    set_item_text(h, ID_TEXT, &t);
    let end = dlg_msg(h, ID_TEXT, MLM_QUERYTEXTLENGTH, 0, 0);
    dlg_msg(h, ID_TEXT, MLM_SETSEL, end, end);
    dlg_msg(h, ID_TEXT, MLM_ENABLEREFRESH, 0, 0);
    crate::trace(format!("log: {} bytes", t.len()).as_bytes());
}

extern "C" fn log_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            dlg_msg(h, ID_TEXT, MLM_SETTEXTLIMIT, u32::MAX, 0);
            set_check(h, ID_FOLLOW, true);
            read_log(h, true);
            unsafe {
                WinStartTimer(app().hab, h, TID_LOG, 1000);
                WinSetFocus(HWND_DESKTOP, item(h, ID_TEXT));
            }
            1
        }
        WM_TIMER if lo(mp1) == TID_LOG => {
            if checked(h, ID_FOLLOW) {
                read_log(h, false);
            }
            0
        }
        WM_COMMAND => {
            let id = lo(mp1);
            if id == DID_OK || id == DID_CANCEL {
                unsafe {
                    WinStopTimer(app().hab, h, TID_LOG);
                    WinDismissDlg(h, id);
                }
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

pub fn log(c: &Container) {
    unsafe { LOG = Log { id: c.id, next: 0, out: Vec::new() } };
    let tpl = template(
        dialog_frame(&[&ansi(&c.name)[..], b" - Output"].concat(), DLG_LOG, 400, 220),
        alloc::vec![
            tpl::item(WC_MLE, b"", WS_VISIBLE | WS_TABSTOP | MLS_BORDER | MLS_VSCROLL | MLS_HSCROLL | MLS_READONLY, (8, 28, 384, 184), ID_TEXT as u16).font(b"10.System Monospaced"),
            button(b"Close", (8, 7, 46), DID_OK, BS_DEFAULT),
            help_button((60, 7, 46), 0x3f5),
            check_box(b"~Show new output as it comes", (120, 9, 180, 10), ID_FOLLOW),
        ],
    );
    run_dialog(app().frame, log_proc, &tpl, 0);
}

// ---- Details ----

static mut SHOWN: u32 = 0;

fn lines(c: &Container) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = Vec::new();
    let mut add = |name: &str, t: &[u8]| v.push([format!("{name:<16}").as_bytes(), t].concat());
    add("Name", &ansi(&c.name));
    add("Number", &num(c.id as i64));
    add("Image", &ansi(&c.image));
    add("State", &ansi(&c.state));
    add("Created", &data::when(c.created));
    add("Command", &ansi(&c.command));
    add("Start again", data::policy_name(c.policy).as_bytes());
    if !c.ports.is_empty() {
        add("Ports", &ansi(&c.ports));
    }
    for (name, path, ro) in &c.volumes {
        let name = if name.is_empty() { "(its own)" } else { name };
        add("Volume", &ansi(&format!("{name} in {path}{}", if *ro { ", read-only" } else { "" })));
    }
    if c.programs > 0 {
        v.push(Vec::new());
        v.extend(data::processes(c.id));
    }
    v
}

fn fill(h: u32) {
    crate::poll();
    let id = unsafe { SHOWN };
    dlg_msg(h, ID_TEXT, LM_DELETEALL, 0, 0);
    match app().containers.iter().find(|c| c.id == id) {
        Some(c) => lines(c).iter().for_each(|l| {
            lb_add(h, ID_TEXT, l);
        }),
        None => {
            lb_add(h, ID_TEXT, b"The container is not there any more.");
        }
    }
}

extern "C" fn details_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            fill(h);
            unsafe { WinSetFocus(HWND_DESKTOP, item(h, ID_TEXT)) };
            1
        }
        WM_COMMAND => {
            match lo(mp1) {
                ID_REFRESH => fill(h),
                id if id == DID_OK || id == DID_CANCEL => {
                    unsafe { WinDismissDlg(h, id) };
                }
                _ => {}
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

pub fn details(c: &Container) {
    unsafe { SHOWN = c.id };
    let tpl = template(
        dialog_frame(&[&ansi(&c.name)[..], b" - Details"].concat(), DLG_DETAILS, 350, 200),
        alloc::vec![
            list_box((8, 28, 334, 164), ID_TEXT, LS_HORZSCROLL).font(b"10.System Monospaced"),
            button(b"Close", (8, 7, 46), DID_OK, BS_DEFAULT),
            button(b"Refresh", (60, 7, 46), ID_REFRESH, 0),
            help_button((112, 7, 46), 0x3f5),
        ],
    );
    run_dialog(app().frame, details_proc, &tpl, 0);
}
