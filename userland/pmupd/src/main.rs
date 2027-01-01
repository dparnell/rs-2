//! PMUPD.EXE: the Update rs2 window of System Setup (docs/UPDATE.md).
//!
//! It says which rs2 this is and whether there is a newer release, has it
//! downloaded and prepared, and restarts the computer, which is when the
//! update is done. The work is RS2UPD's: each step is a run of it on a pipe
//! with /WINDOW, whose lines (`@` and a word) move this window from one
//! `State` to the next. Nothing can be half done here: closing the window
//! ends RS2UPD, and its download goes on from there the next time.
//!
//! What PMUPD is started with goes to RS2UPD (`/FROM:address`).
//!
//! A line on the serial port (`[pmupd] ...`) tells each state.

#![no_std]
#![no_main]

extern crate alloc;

#[allow(dead_code)]
#[path = "../../pmchkdsk/src/child.rs"]
mod child;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use pmkit::*;

os2::entry!(main);

unsafe extern "C" {
    /// Close the programs (they may ask about unsaved work), then turn off
    /// (0) or restart (1). FALSE without the Workplace Shell.
    #[link_name = "PMWP.9101"]
    fn Rs2ShutdownSystem(restart: u32) -> u32;
}

const DLG_MAIN: u16 = 100;
const ID_HERE: u32 = 101;
const ID_LATEST: u32 = 102;
const ID_STATUS: u32 = 103;
const ID_BAR: u32 = 104;
const ID_ACTION: u32 = 105;
const ID_SECOND: u32 = 106;
const ID_CLOSE: u32 = 107;

const WM_LINE: u32 = WM_USER + 1;
const WM_ENDED: u32 = WM_USER + 2;

const TID_SWEEP: u32 = 1;
const SWEEP_MS: u32 = 120;

const TITLE: &[u8] = b"Update rs2";
const FILEDLG_SIZE: usize = 328;
const MB_QUERY: u32 = 0x0010;
const FDS_CENTER: u32 = 1;
const FDS_OPEN_DIALOG: u32 = 0x100;

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    /// RS2UPD /CHECK runs.
    Checking,
    /// Nothing newer.
    Current,
    Newer,
    /// The ISO the user chose is looked at.
    Reading,
    /// The download, or the preparation.
    Working,
    /// The next start does the update.
    Ready,
    Cancelling,
    /// The status says why; the action tries again.
    Failed,
}

struct App {
    dlg: u32,
    hab: u32,
    child: Option<child::Child>,
    state: State,
    /// What PMUPD was started with.
    args: String,
    /// The ISO the user chose, and its version.
    iso: Option<String>,
    version: String,
    /// RS2UPD's last @ERROR.
    error: String,
    /// The release that was found is newer: what Try again installs.
    newer: bool,
    /// The user pressed Stop.
    stopped: bool,
    /// The bar moves to and fro.
    sweeping: bool,
    /// Ready was said.
    ready: bool,
}

static mut APP: App = App {
    dlg: 0,
    hab: 0,
    child: None,
    state: State::Checking,
    args: String::new(),
    iso: None,
    version: String::new(),
    error: String::new(),
    newer: false,
    stopped: false,
    sweeping: false,
    ready: false,
};

fn app() -> &'static mut App {
    unsafe { &mut *core::ptr::addr_of_mut!(APP) }
}

/// Text from RS2UPD, as bytes of the code page.
fn bytes(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u32 as u8).collect()
}

fn text(id: u32, s: &str) {
    set_item_text(app().dlg, id, &bytes(s));
}

fn main(s: &os2::Startup) -> u32 {
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    if hmq == 0 {
        os2::println!("PMUPD: Presentation Manager is not available (RS2UPD works without it)");
        return 1;
    }
    let a = app();
    a.hab = hab;
    a.args = s.args().iter().map(|&b| b as char).collect::<String>().trim().to_string();
    progress::register(hab);
    let dlg = unsafe { WinCreateDlg(HWND_DESKTOP, 0, main_proc as *const () as u32, main_template().as_ptr(), 0) };
    if dlg == 0 {
        trace("pmupd", b"no window");
        return 1;
    }
    a.dlg = dlg;
    let icon = unsafe { WinLoadPointer(HWND_DESKTOP, 0, 1) };
    if icon != 0 {
        send(dlg, WM_SETICON, icon, 0);
    }
    // The bar, in the room between the status and the buttons.
    let (top, side) = (window_pos(item(dlg, ID_ACTION)), window_pos(item(dlg, ID_STATUS)));
    let bar = progress::create(dlg, ID_BAR);
    unsafe { WinSetWindowPos(bar, 0, side.x, top.y + top.cy + 8, side.cx, 22, SWP_MOVE | SWP_SIZE) };
    center(dlg);
    check();
    unsafe {
        WinShowWindow(dlg, 1);
        WinSetFocus(HWND_DESKTOP, item(dlg, ID_CLOSE));
    }
    message_loop(hab);
    stop_child();
    unsafe {
        WinDestroyWindow(dlg);
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    0
}

fn main_template() -> Vec<u8> {
    let fcf = FCF_TITLEBAR | FCF_SYSMENU | FCF_MINBUTTON | FCF_TASKLIST | FCF_NOBYTEALIGN;
    let mut frame = tpl::item(WC_FRAME, TITLE, WS_CLIPSIBLINGS | WS_SAVEBITS | FS_DLGBORDER | FS_NOBYTEALIGN, (20, 20, 276, 112), DLG_MAIN);
    frame.ctl = fcf.to_le_bytes().to_vec();
    let l = DT_LEFT | DT_VCENTER;
    template(
        frame,
        alloc::vec![
            label(b"This system:", (8, 96, 62, 9), l),
            text_id(b"", (72, 96, 196, 9), ID_HERE, l),
            label(b"Latest release:", (8, 84, 62, 9), l),
            text_id(b"", (72, 84, 196, 9), ID_LATEST, l),
            text_id(b"", (8, 41, 260, 36), ID_STATUS, DT_LEFT | DT_TOP | DT_WORDBREAK),
            button(b"Check ~again", (8, 6, 92), ID_ACTION, BS_DEFAULT).group(),
            button(b"Use an ~ISO file...", (106, 6, 92), ID_SECOND, 0),
            button(b"Close", (204, 6, 64), ID_CLOSE, 0),
        ],
    )
}

/// Show `state`: the status line, the bar and what the buttons do.
fn show(state: State, status: &str) {
    let a = app();
    a.state = state;
    trace("pmupd", format!("{state:?}: {status}").as_bytes());
    text(ID_STATUS, status);
    let (action, second) = match state {
        State::Checking | State::Reading | State::Cancelling => ("Check ~again", "Use an ~ISO file..."),
        State::Current => ("Check ~again", "Use an ~ISO file..."),
        State::Newer => ("~Download and prepare", "Use an ~ISO file..."),
        State::Working => ("~Stop", "Use an ~ISO file..."),
        State::Ready => ("~Restart now", "~Cancel the update"),
        State::Failed => ("~Try again", "Use an ~ISO file..."),
    };
    text(ID_ACTION, action);
    text(ID_SECOND, second);
    let busy = matches!(state, State::Checking | State::Reading | State::Working | State::Cancelling);
    enable(a.dlg, ID_ACTION, !busy || state == State::Working);
    enable(a.dlg, ID_SECOND, !busy);
    sweep(busy);
    unsafe { WinShowWindow(item(a.dlg, ID_BAR), busy as u32) };
    // Enter is the next step (if the user is in this window at all).
    let focus = unsafe { WinQueryFocus(HWND_DESKTOP) };
    if matches!(state, State::Newer | State::Ready) && focus != 0 && unsafe { WinQueryWindow(focus, QW_PARENT) } == a.dlg {
        unsafe { WinSetFocus(HWND_DESKTOP, item(a.dlg, ID_ACTION)) };
    }
}

/// Have the bar move to and fro, or not.
fn sweep(on: bool) {
    let a = app();
    if on != a.sweeping {
        a.sweeping = on;
        unsafe {
            if on {
                WinStartTimer(a.hab, a.dlg, TID_SWEEP, SWEEP_MS);
            } else {
                WinStopTimer(a.hab, a.dlg, TID_SWEEP);
            }
        }
    }
}

/// Run RS2UPD; its lines come as WM_LINE, its end as WM_ENDED.
fn run(args: &str) {
    let a = app();
    a.error.clear();
    a.stopped = false;
    a.ready = false;
    let args = format!("/WINDOW {args} {}", a.args);
    let started = match child::find_program(&[b"RS2UPD.EXE"]) {
        Some(p) => child::start_lines(&p, &bytes(&args), a.dlg, WM_LINE, WM_ENDED, true).map_err(|rc| format!("RS2UPD.EXE cannot be started (error {rc}).")),
        None => Err("RS2UPD.EXE is not there.".to_string()),
    };
    match started {
        Ok(c) => a.child = Some(c),
        Err(e) => show(State::Failed, &e),
    }
}

fn stop_child() {
    if let Some(mut c) = app().child.take() {
        c.kill();
        c.close();
    }
}

fn check() {
    let a = app();
    a.iso = None;
    a.newer = false;
    show(State::Checking, "Looking for a newer release...");
    run("/CHECK");
}

/// Download the release, or take the ISO, and prepare the update.
fn install() {
    let iso = app().iso.as_ref().map(|i| format!(" \"{i}\"")).unwrap_or_default();
    show(State::Working, if iso.is_empty() { "Starting the download..." } else { "Preparing the update..." });
    run(&format!("/YES{iso}"));
}

fn choose_iso() {
    let a = app();
    let mut fd = alloc::vec![0u8; FILEDLG_SIZE];
    let mut put = |at: usize, v: u32| fd[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, FILEDLG_SIZE as u32);
    put(4, FDS_CENTER | FDS_OPEN_DIALOG);
    put(20, b"Use an ISO file\0".as_ptr() as u32);
    put(24, b"~Open\0".as_ptr() as u32);
    fd[52..57].copy_from_slice(b"*.ISO");
    fd[326..328].copy_from_slice(&(-1i16).to_le_bytes());
    let shown = unsafe { WinFileDlg(HWND_DESKTOP, a.dlg, fd.as_mut_ptr()) } != 0;
    if !shown || u32::from_le_bytes(fd[12..16].try_into().unwrap()) != DID_OK {
        return;
    }
    let name: String = until_nul(&fd[52..312]).iter().map(|&b| b as char).collect();
    if name.is_empty() {
        return;
    }
    show(State::Reading, &format!("Reading {name}..."));
    run(&format!("/CHECK \"{name}\""));
    a.iso = Some(name);
}

/// A line of RS2UPD's.
fn line(l: &str) {
    let a = app();
    let Some((word, rest)) = l.strip_prefix('@').map(|l| l.split_once(' ').unwrap_or((l, ""))) else { return };
    match word {
        "HERE" => text(ID_HERE, rest),
        "LATEST" => {
            let f: Vec<&str> = rest.split(' ').collect();
            if let [verdict, tag, date, mb] = f[..] {
                a.newer = verdict == "newer";
                a.version = format!("rs2 {tag}");
                text(ID_LATEST, &format!("rs2 {tag} of {date} ({mb} MB)"));
            }
        }
        "ISO" => a.version = rest.to_string(),
        "READY" => {
            a.ready = true;
            a.version = rest.to_string();
        }
        "ERROR" => a.error = rest.to_string(),
        "STEP" if a.state == State::Working && !a.stopped => {
            text(ID_STATUS, rest);
            trace("pmupd", rest.as_bytes());
            sweep(true);
        }
        "GET" if a.state == State::Working && !a.stopped => {
            let f: Vec<u32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
            if let [at, size] = f[..] {
                sweep(false);
                progress::set(item(a.dlg, ID_BAR), at * 100 / size.max(1));
                text(ID_STATUS, &format!("Downloading {}: {at} of {size} MB.\nYou can go on working meanwhile.", a.version));
            }
        }
        _ => {}
    }
}

/// RS2UPD ended.
fn ended(code: u32) {
    let a = app();
    if let Some(mut c) = a.child.take() {
        c.close();
    }
    if a.stopped {
        show(if a.newer && a.iso.is_none() { State::Newer } else { State::Current }, "Stopped. What was downloaded is kept: the next download goes on from there.");
        return;
    }
    // The system is as it was, whatever went wrong.
    if code != 0 {
        let mut why = if a.error.is_empty() { format!("RS2UPD ended with code {code}") } else { a.error.clone() };
        if let Some(c) = why.get_mut(..1) {
            c.make_ascii_uppercase();
        }
        if !why.ends_with('.') {
            why.push('.');
        }
        show(State::Failed, &why);
        return;
    }
    match a.state {
        _ if a.ready => show(State::Ready, &format!("The update to {} is prepared. It is done when the computer restarts, which takes a few minutes; until then everything works as before.", a.version)),
        State::Checking if a.newer => show(State::Newer, &format!("{} can be installed. Your settings, desktop, programs and files are kept.", a.version)),
        State::Checking => show(State::Current, "This system is up to date."),
        State::Reading => {
            let q = format!("Update this system to {}?\n\nYour settings, desktop, programs and files are kept.", a.version);
            if message(a.dlg, &bytes(&q), TITLE, MB_YESNO | MB_QUERY) == MBID_YES {
                install();
            } else {
                check();
            }
        }
        _ => check(),
    }
}

fn action() {
    let a = app();
    match a.state {
        State::Current => check(),
        State::Newer => {
            a.iso = None;
            install();
        }
        State::Failed if a.iso.is_some() || a.newer => install(),
        State::Failed => check(),
        State::Working => {
            a.stopped = true;
            if let Some(c) = &a.child {
                c.kill();
            }
        }
        State::Ready => {
            let q = b"Close all programs and restart the computer?\n\nThe update is done before the desktop comes up. Do not turn off the computer meanwhile.";
            if message(a.dlg, q, TITLE, MB_YESNO | MB_QUERY) == MBID_YES && unsafe { Rs2ShutdownSystem(1) } == 0 {
                message(a.dlg, b"The computer cannot be restarted from here. Shut it down and start it again.", TITLE, MB_OK | MB_WARNING);
            }
        }
        _ => {}
    }
}

extern "C" fn main_proc(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_COMMAND => {
            match lo(mp1) {
                ID_ACTION => action(),
                ID_SECOND if app().state == State::Ready => {
                    show(State::Cancelling, "Cancelling the update...");
                    run("/CANCEL");
                }
                ID_SECOND => choose_iso(),
                ID_CLOSE | DID_CANCEL => {
                    post(h, WM_QUIT, 0, 0);
                }
                _ => {}
            }
            0
        }
        WM_LINE => {
            let l: String = child::take_line(mp2).iter().map(|&b| b as char).collect();
            line(&l);
            0
        }
        WM_ENDED => {
            ended(mp1);
            0
        }
        WM_TIMER if lo(mp1) == TID_SWEEP => {
            if app().sweeping {
                progress::sweep(item(h, ID_BAR));
            }
            0
        }
        WM_CLOSE => {
            post(h, WM_QUIT, 0, 0);
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}
