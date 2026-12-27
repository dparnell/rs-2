//! DRVSETUP.EXE: the Device Drivers window of System Setup: which of the
//! loadable drivers (`.KMD`, docs/MODULES.md) run in the kernel and which
//! in a process of their own (docs/DRIVER-PROCESSES.md).
//!
//! One window (a dialog, as WIFIPM's): the drivers, those that run a device
//! of this computer first, with where each runs now and where it is to run
//! from the next start on; under the list what is known of the one
//! selected, and the two choices. A choice is saved at once (RS2API 805,
//! `\RS2\CMDLINE` on the start-up partition) and takes effect at the next
//! start. A driver that has to stay in the kernel offers no choice and
//! says why. `KMOD SET` does the same from a command prompt.
//!
//! A line on the serial port (`[drvsetup] ...`) tells what it found and
//! what was chosen.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use pmkit::*;

os2::entry!(main);

unsafe extern "C" {
    #[link_name = "RS2API.804"]
    fn Rs2ModQueryChoices(buf: *mut u8, cb: u32, needed: *mut u32) -> u32;
    #[link_name = "RS2API.805"]
    fn Rs2ModSetChoice(file: *const u8, process: u32, msg: *mut u8, cb: u32) -> u32;
}

const DLG_MAIN: u16 = 100;
const ID_LIST: u32 = 101;
const ID_KERNEL: u32 = 102;
const ID_PROCESS: u32 = 103;
const ID_NOTE: u32 = 104;
const ID_ABOUT: u32 = 105;
const ID_CLOSE: u32 = 106;
const ID_PENDING: u32 = 107;

const TID_REFRESH: u32 = 1;
/// Where the drivers run is asked again this often (ms).
const REFRESH_MS: u32 = 3000;
/// The height of a driver's line (pixels).
const ROW: u32 = 20;
/// Where the columns begin (hundredths of the list's width).
const COLUMNS: [i32; 3] = [0, 54, 77];

const TITLE: &[u8] = b"Device Drivers";
const ERROR_BUFFER_OVERFLOW: u32 = 111;

#[derive(Clone, PartialEq)]
struct Driver {
    file: String,
    name: String,
    /// "kernel", "process 12", "stopped", "restarting", "failed", "not loaded".
    now: String,
    /// From the next start on: in a process.
    next: bool,
    /// "good", "slower", "untested", "kernel".
    fit: String,
    /// The PCI functions it runs ("-": it is not a driver of PCI devices).
    devices: String,
    note: String,
}

impl Driver {
    fn in_process(&self) -> bool {
        // One that stopped or is being restarted runs in one, too.
        self.now.starts_with("process") || self.now == "stopped" || self.now == "restarting"
    }
    fn pending(&self) -> bool {
        self.now != "not loaded" && self.next != self.in_process()
    }
    fn fixed(&self) -> bool {
        self.fit == "kernel"
    }
}

struct App {
    dlg: u32,
    drivers: Vec<Driver>,
    /// Why no choice can be saved (empty: one can).
    locked: String,
}

static mut APP: App = App { dlg: 0, drivers: Vec::new(), locked: String::new() };

fn app() -> &'static mut App {
    unsafe { &mut *core::ptr::addr_of_mut!(APP) }
}

fn query() -> String {
    let mut cb = 8192u32;
    loop {
        let mut buf = alloc::vec![0u8; cb as usize];
        let mut need = 0;
        match unsafe { Rs2ModQueryChoices(buf.as_mut_ptr(), cb, &mut need) } {
            0 => return until_nul(&buf).iter().map(|&b| b as char).collect(),
            ERROR_BUFFER_OVERFLOW if need > cb => cb = need,
            _ => return String::new(),
        }
    }
}

/// The drivers, those with a device first, and why no choice can be saved.
fn parse(t: &str) -> (Vec<Driver>, String) {
    let mut v = Vec::new();
    let mut locked = String::new();
    for l in t.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if let ["*", why] = f[..] {
            locked = why.into();
        }
        let [file, name, now, next, fit, devices, note] = f[..] else { continue };
        v.push(Driver { file: file.into(), name: name.into(), now: now.into(), next: next == "process", fit: fit.into(), devices: devices.into(), note: note.into() });
    }
    let key = |d: &Driver| (d.devices.is_empty(), d.name.to_ascii_lowercase());
    v.sort_by(|a, b| key(a).cmp(&key(b)));
    (v, locked)
}

fn bytes(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u32 as u8).collect()
}

fn main(_: &os2::Startup) -> u32 {
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    if hmq == 0 {
        os2::println!("DRVSETUP: Presentation Manager is not available (KMOD SET works without it)");
        return 1;
    }
    let dlg = unsafe { WinCreateDlg(HWND_DESKTOP, 0, main_proc as *const () as u32, main_template().as_ptr(), 0) };
    if dlg == 0 {
        trace("drvsetup", b"no window");
        return 1;
    }
    app().dlg = dlg;
    let icon = unsafe { WinLoadPointer(HWND_DESKTOP, 0, 1) };
    if icon != 0 {
        send(dlg, WM_SETICON, icon, 0);
    }
    refresh();
    dlg_msg(dlg, ID_LIST, LM_SELECTITEM, 0, 1);
    show_selected();
    let a = app();
    trace("drvsetup", alloc::format!("started: {} drivers, {}", a.drivers.len(), if a.locked.is_empty() { "choices can be saved" } else { &a.locked }).as_bytes());
    center(dlg);
    unsafe {
        WinShowWindow(dlg, 1);
        WinSetFocus(HWND_DESKTOP, pmkit::item(dlg, ID_LIST));
        WinStartTimer(hab, dlg, TID_REFRESH, REFRESH_MS);
    }
    message_loop(hab);
    unsafe {
        WinStopTimer(hab, dlg, TID_REFRESH);
        WinDestroyWindow(dlg);
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    0
}

fn main_template() -> Vec<u8> {
    let fcf = FCF_TITLEBAR | FCF_SYSMENU | FCF_MINBUTTON | FCF_TASKLIST | FCF_NOBYTEALIGN;
    let mut frame = tpl::item(WC_FRAME, TITLE, WS_CLIPSIBLINGS | WS_SAVEBITS | FS_DLGBORDER | FS_NOBYTEALIGN, (20, 20, 300, 246), DLG_MAIN);
    frame.ctl = fcf.to_le_bytes().to_vec();
    let l = DT_LEFT | DT_VCENTER;
    let wrap = DT_LEFT | DT_TOP | DT_WORDBREAK;
    const W: i16 = 288;
    let at = |c: usize| 9 + (COLUMNS[c] * (W as i32 - 12) / 100) as i16;
    template(
        frame,
        alloc::vec![
            label(b"If a driver in a process of its own crashes, only that process ends and rs2 starts it again. In the kernel it would stop the whole system.", (8, 222, 284, 18), wrap),
            label(b"Driver", (at(0), 209, 120, 9), l),
            label(b"Runs in", (at(1), 209, 60, 9), l),
            label(b"From the next start", (at(2), 209, 74, 9), l),
            list_box((6, 98, W, 110), ID_LIST, LS_OWNERDRAW | LS_NOADJUSTPOS).group(),
            group_box(b"Selected driver", (6, 34, W, 62)),
            text_id(b"", (14, 77, 272, 9), ID_ABOUT, l),
            radio(b"Run in the ~kernel", (12, 65, 110, 10), ID_KERNEL).group(),
            radio(b"Run in a ~process of its own", (128, 65, 150, 10), ID_PROCESS),
            text_id(b"", (14, 38, 272, 25), ID_NOTE, wrap),
            button(b"Close", (6, 6, 48), ID_CLOSE, BS_DEFAULT).group(),
            text_id(b"", (62, 5, 230, 18), ID_PENDING, wrap),
        ],
    )
}

fn selected() -> Option<usize> {
    let i = dlg_msg(app().dlg, ID_LIST, LM_QUERYSELECTION, LIT_FIRST, 0) as i32;
    usize::try_from(i).ok().filter(|&i| i < app().drivers.len())
}

/// Ask again, and show what changed.
fn refresh() {
    let a = app();
    let (drivers, locked) = parse(&query());
    if drivers == a.drivers && locked == a.locked {
        return;
    }
    let same = drivers.len() == a.drivers.len() && drivers.iter().zip(&a.drivers).all(|(x, y)| x.file == y.file);
    let keep = selected().map(|i| a.drivers[i].file.clone());
    (a.drivers, a.locked) = (drivers, locked);
    if same {
        invalidate(pmkit::item(a.dlg, ID_LIST));
    } else {
        dlg_msg(a.dlg, ID_LIST, LM_DELETEALL, 0, 0);
        for d in &a.drivers {
            // The text is for keyboard search; the line is drawn here.
            lb_add(a.dlg, ID_LIST, &bytes(&d.name));
        }
        if let Some(i) = keep.and_then(|k| a.drivers.iter().position(|d| d.file == k)) {
            dlg_msg(a.dlg, ID_LIST, LM_SELECTITEM, i as u32, 1);
        }
    }
    show_selected();
}

fn show_selected() {
    let a = app();
    let dlg = a.dlg;
    let d = selected().map(|i| a.drivers[i].clone());
    let (mut about, mut note) = (String::new(), String::new());
    if let Some(d) = &d {
        about = alloc::format!("{} ({})", d.name, d.file);
        match d.devices.as_str() {
            "-" => {}
            "" => about += ": no device for it in this computer",
            at => about += &alloc::format!(": PCI device {at}"),
        }
        note = d.note.clone();
        match d.now.as_str() {
            "stopped" => note = alloc::format!("The driver kept failing and has been stopped. {note}"),
            "failed" => note = alloc::format!("The driver did not start. {note}"),
            _ => {}
        }
        if !a.locked.is_empty() && !d.fixed() {
            note = a.locked.clone();
        }
    }
    let free = a.locked.is_empty() && d.as_ref().is_some_and(|d| !d.fixed());
    let process = d.as_ref().is_some_and(|d| d.next && !d.fixed());
    set_item_text(dlg, ID_ABOUT, &bytes(&about));
    set_item_text(dlg, ID_NOTE, &bytes(&note));
    set_check(dlg, ID_KERNEL, d.is_some() && !process);
    set_check(dlg, ID_PROCESS, process);
    enable(dlg, ID_KERNEL, free);
    // One that is in a process although it does not suit can go back.
    enable(dlg, ID_PROCESS, free);
    let pending = a.drivers.iter().any(Driver::pending);
    set_item_text(dlg, ID_PENDING, if pending { b"The changes take effect when the computer is started again." } else { b"" });
}

fn choose(process: bool) {
    let a = app();
    let Some(i) = selected() else { return };
    let d = a.drivers[i].clone();
    if d.next != process {
        let mut msg = [0u8; 256];
        let rc = unsafe { Rs2ModSetChoice(z(d.file.as_bytes()).as_ptr(), process as u32, msg.as_mut_ptr(), msg.len() as u32) };
        trace("drvsetup", alloc::format!("{}: {}: {rc}", d.file, if process { "process" } else { "kernel" }).as_bytes());
        if rc != 0 {
            message(a.dlg, until_nul(&msg), TITLE, MB_OK | MB_WARNING);
        }
        refresh();
    }
    show_selected();
}

extern "C" fn main_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            app().dlg = h;
            0
        }
        WM_MEASUREITEM => ROW,
        WM_DRAWITEM if lo(mp1) == ID_LIST && mp2 != 0 => draw_item(mp2 as *mut u32),
        WM_CONTROL => {
            match (lo(mp1), hi(mp1)) {
                (ID_LIST, LN_SELECT) => show_selected(),
                (id @ (ID_KERNEL | ID_PROCESS), BN_CLICKED | BN_DBLCLICKED) => choose(id == ID_PROCESS),
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            if lo(mp1) == ID_CLOSE || lo(mp1) == DID_CANCEL {
                post(h, WM_QUIT, 0, 0);
            }
            0
        }
        WM_TIMER if lo(mp1) == TID_REFRESH => {
            refresh();
            0
        }
        WM_CLOSE => {
            post(h, WM_QUIT, 0, 0);
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

/// WM_DRAWITEM: an OWNERITEM (hwnd, hps, fsState, fsAttribute,
/// fsStateOld, fsAttributeOld, rclItem, idItem, hItem). Drivers without a
/// device are grey.
fn draw_item(oi: *mut u32) -> u32 {
    let hps = unsafe { *oi.add(1) };
    let on = unsafe { *oi.add(2) } != 0;
    let (l, b, r, t) = unsafe { (*oi.add(6) as i32, *oi.add(7) as i32, *oi.add(8) as i32, *oi.add(9) as i32) };
    let Some(d) = app().drivers.get(unsafe { *oi.add(10) } as usize) else { return 0 };
    let (bg, fg) = if on { (SYSCLR_HILITEBACKGROUND, SYSCLR_HILITEFOREGROUND) } else { (SYSCLR_WINDOW, SYSCLR_WINDOWTEXT) };
    let fg = if d.devices.is_empty() && !on { SYSCLR_BUTTONDARK } else { fg };
    unsafe { WinFillRect(hps, &RectL { l, b, r, t }, bg) };
    let now: &str = match d.now.as_str() {
        "kernel" => "Kernel",
        "stopped" => "Stopped",
        "restarting" => "Restarting",
        "failed" => "Failed",
        "not loaded" => "Not loaded",
        s => &alloc::format!("Process{}", s.trim_start_matches("process")),
    };
    let next = match (d.fixed(), d.next) {
        (true, _) => "Kernel only",
        (_, true) => "Process",
        _ => "Kernel",
    };
    for (i, s) in [&d.name, now, next].iter().enumerate() {
        let x = |c: i32| l + 6 + (r - l - 6) * c / 100;
        let mut rc = RectL { l: x(COLUMNS[i]), b, r: COLUMNS.get(i + 1).map_or(r - 2, |&c| x(c) - 4), t };
        let s = z(&bytes(s));
        unsafe { WinDrawText(hps, -1, s.as_ptr(), &mut rc, fg, bg, DT_LEFT | DT_VCENTER) };
    }
    // Drawn: nothing for the list box to invert.
    unsafe {
        *oi.add(2) = 0;
        *oi.add(4) = 0;
    }
    1
}
