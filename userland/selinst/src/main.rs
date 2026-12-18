//! Selective Install and Selective Uninstall: rs2's own versions of
//! Warp 4's (`\OS2\INSTALL\INSTALL.EXE` and `UNINSTAL.EXE`, in System
//! Setup's Install/Remove folder, as IBM's INI.RC places them).
//!
//! One program, two names: UNINSTAL.EXE (or `/U`) removes, anything else
//! installs. Both show rs2's optional components (`RS2COMP.LST`, from
//! dist/components.txt) as Warp 4's windows show its features: a check box
//! per feature with its size and a **More...** button that lists its
//! parts, each with its own check box.
//!
//! - Selective Install: the parts not on the boot drive (and, checked
//!   again, those that are, to put them back as they came); the disk space
//!   the choice needs beside what is free. **Install** asks for the source
//!   (rs2's CD or USB stick, found by itself when it is in a drive: its
//!   `C.IMG`; or a directory with an rs2 system's files), copies the files
//!   and makes the parts' objects (WinCreateObject, IBM's object IDs).
//! - Selective Uninstall: the parts on the boot drive, with their sizes and
//!   "Selected for deletion (bytes)"; **Uninstall** asks, then destroys the
//!   parts' objects and deletes their files.

#![no_std]
#![no_main]

extern crate alloc;

mod comp;
mod media;

use alloc::string::String;
use alloc::vec::Vec;

use comp::Feature;
use pmkit::*;

os2::entry!(main);

const ID_MAIN: u16 = 100;
const ID_MORE_DLG: u16 = 101;
const ID_SOURCE_DLG: u16 = 102;
const ID_CHECK: u32 = 200;
const ID_MORE: u32 = 300;
const ID_AVAIL: u32 = 400;
const ID_NEEDED: u32 = 401;
const ID_STATUS: u32 = 402;
const ID_HELP: u32 = 3;
const ID_ENTRY: u32 = 10;
const ID_PART: u32 = 500;

/// WPHELP.HLP's panels (the program objects' HELPPANEL, IBM's numbers).
const PANEL_INSTALL: u16 = 12220;
const PANEL_UNINSTALL: u16 = 32162;

struct App {
    uninstall: bool,
    features: Vec<Feature>,
    help: Option<&'static mut help::Help>,
    /// The feature the More... dialog shows.
    more: usize,
    source: String,
}

static mut APP: Option<App> = None;

fn app() -> &'static mut App {
    unsafe { (*core::ptr::addr_of_mut!(APP)).as_mut().unwrap() }
}

fn title() -> &'static [u8] {
    if app().uninstall { b"Selective Uninstall" } else { b"Selective Install" }
}

fn mb(b: u64) -> String {
    alloc::format!("{}.{}MB", b / 1_048_576, b % 1_048_576 * 10 / 1_048_576)
}

fn kb(b: u32) -> String {
    alloc::format!("{}KB", b.div_ceil(1024))
}

/// The bytes a feature means here: to install, all of it; to remove,
/// what is on the drive.
fn feature_bytes(f: &Feature) -> u64 {
    if app().uninstall { f.parts.iter().map(|p| p.present as u64).sum() } else { f.parts.iter().map(|p| p.size() as u64).sum() }
}

fn selected_bytes() -> u64 {
    let a = app();
    let parts = a.features.iter().flat_map(|f| f.parts.iter()).filter(|p| p.selected);
    if a.uninstall { parts.map(|p| p.present as u64).sum() } else { parts.map(|p| p.size().saturating_sub(p.present) as u64).sum() }
}

/// A part can be chosen: to remove, when some of it is there.
fn choosable(p: &comp::Part) -> bool {
    !app().uninstall || p.any_present()
}

fn show_help(panel: u16) {
    let a = app();
    help::request(a.help.as_deref(), HWND_DESKTOP, b"WPHELP.HLP", title(), 0x0222, panel as u32, 0);
}

// ---- The first page ----

fn update(h: u32) {
    let a = app();
    for (i, f) in a.features.iter().enumerate() {
        let any = f.parts.iter().any(|p| p.selected);
        set_check(h, ID_CHECK + i as u32, any);
        enable(h, ID_MORE + i as u32, any);
        enable(h, ID_CHECK + i as u32, f.parts.iter().any(choosable));
    }
    if a.uninstall {
        set_item_text(h, ID_NEEDED, alloc::format!("Selected for deletion (bytes): {}", selected_bytes()).as_bytes());
    } else {
        set_item_text(h, ID_AVAIL, alloc::format!("Available: {}", mb(comp::free_bytes())).as_bytes());
        set_item_text(h, ID_NEEDED, alloc::format!("Needed: {}", mb(selected_bytes())).as_bytes());
    }
    enable(h, DID_OK, a.features.iter().flat_map(|f| f.parts.iter()).any(|p| p.selected));
}

fn row_text(f: &Feature) -> Vec<u8> {
    alloc::format!("{} ({})", f.title, mb(feature_bytes(f))).into_bytes()
}

extern "C" fn main_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            update(h);
            0
        }
        WM_CONTROL if hi(a) == BN_CLICKED && (ID_CHECK..ID_MORE).contains(&lo(a)) => {
            let i = (lo(a) - ID_CHECK) as usize;
            let on = checked(h, lo(a));
            let un = app().uninstall;
            if let Some(f) = app().features.get_mut(i) {
                for p in &mut f.parts {
                    // To install, checking a feature takes what is missing
                    // (or all of it when nothing is).
                    p.selected = on && (if un { p.any_present() } else { !p.installed });
                }
                if on && !un && !f.parts.iter().any(|p| p.selected) {
                    f.parts.iter_mut().for_each(|p| p.selected = true);
                }
            }
            update(h);
            0
        }
        WM_COMMAND => {
            match lo(a) {
                id if (ID_MORE..ID_AVAIL).contains(&id) => {
                    app().more = (id - ID_MORE) as usize;
                    more_dialog(h);
                    update(h);
                }
                DID_OK => {
                    if go(h) {
                        unsafe { WinDismissDlg(h, DID_OK) };
                    }
                }
                ID_HELP => show_help(if app().uninstall { PANEL_UNINSTALL } else { PANEL_INSTALL }),
                _ => unsafe {
                    WinDismissDlg(h, DID_CANCEL);
                },
            }
            0
        }
        WM_HELP => {
            show_help(if app().uninstall { PANEL_UNINSTALL } else { PANEL_INSTALL });
            0
        }
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

fn main_template() -> Vec<u8> {
    let a = app();
    let n = a.features.len() as i16;
    let cx = 300;
    let cy = 92 + 16 * n;
    let what = if a.uninstall { &b"remove"[..] } else { b"install" };
    let mut v = alloc::vec![
        label(
            &[&b"Make sure there is a check in the box next to the features you wish to "[..], what, b". Select \"More...\" to make additional choices for a feature."].concat(),
            (8, cy - 34, cx - 16, 26),
            DT_LEFT | DT_TOP | DT_WORDBREAK,
        ),
    ];
    for (i, f) in a.features.iter().enumerate() {
        let y = cy - 52 - 16 * i as i16;
        v.push(check_box(&row_text(f), (10, y, 206, 10), ID_CHECK + i as u32));
        v.push(button(b"More...", (226, y - 2, 60), ID_MORE + i as u32, 0));
    }
    // A line of progress while it works.
    v.push(text_id(b"", (10, 20, if a.uninstall { 280 } else { 150 }, 9), ID_STATUS, DT_LEFT));
    if a.uninstall {
        v.push(text_id(b"", (10, 34, 220, 9), ID_NEEDED, DT_LEFT));
    } else {
        let d = comp::boot_drive() as char;
        v.push(group_box(alloc::format!("Disk space (drive {d}:)").as_bytes(), (166, 24, 124, 36)));
        v.push(text_id(b"", (174, 38, 110, 9), ID_AVAIL, DT_LEFT));
        v.push(text_id(b"", (174, 28, 110, 9), ID_NEEDED, DT_LEFT));
    }
    v.push(button(if a.uninstall { b"~Uninstall" } else { b"~Install..." }, (8, 4, 60), DID_OK, BS_DEFAULT));
    v.push(button(b"Cancel", (72, 4, 60), DID_CANCEL, 0));
    v.push(button(b"Help", (136, 4, 60), ID_HELP, BS_NOPOINTERFOCUS));
    let mut f = dialog_frame(title(), ID_MAIN, cx, cy);
    f.ctl = (FCF_TITLEBAR | FCF_SYSMENU | FCF_TASKLIST).to_le_bytes().to_vec();
    template(f, v)
}

// ---- More... ----

extern "C" fn more_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            let f = &app().features[app().more];
            for (i, p) in f.parts.iter().enumerate() {
                set_check(h, ID_PART + i as u32, p.selected);
                enable(h, ID_PART + i as u32, choosable(p));
            }
            0
        }
        WM_COMMAND => {
            match lo(a) {
                DID_OK => {
                    let m = app().more;
                    for i in 0..app().features[m].parts.len() {
                        let on = checked(h, ID_PART + i as u32);
                        app().features[m].parts[i].selected = on;
                    }
                    unsafe { WinDismissDlg(h, DID_OK) };
                }
                ID_HELP => show_help(if app().uninstall { PANEL_UNINSTALL } else { PANEL_INSTALL }),
                _ => unsafe {
                    WinDismissDlg(h, DID_CANCEL);
                },
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

fn more_dialog(owner: u32) {
    let a = app();
    let f = &a.features[a.more];
    let n = f.parts.len() as i16;
    let cx = 260;
    let cy = 62 + 12 * n;
    let what = if a.uninstall { &b"you wish to remove."[..] } else { b"you want to install." };
    let mut v = alloc::vec![label(&[&b"Make sure there is a check mark next to each application "[..], what].concat(), (8, cy - 34, cx - 16, 20), DT_LEFT | DT_TOP | DT_WORDBREAK)];
    for (i, p) in f.parts.iter().enumerate() {
        let size = if a.uninstall { p.present } else { p.size() };
        let mut t = alloc::format!("{} ({})", p.title, kb(size));
        if !a.uninstall && p.installed {
            t.push_str("  - installed");
        }
        v.push(check_box(t.as_bytes(), (12, cy - 48 - 12 * i as i16, cx - 24, 10), ID_PART + i as u32));
    }
    v.push(button(b"OK", (8, 4, 50), DID_OK, BS_DEFAULT));
    v.push(button(b"Cancel", (62, 4, 50), DID_CANCEL, 0));
    v.push(button(b"Help", (116, 4, 50), ID_HELP, BS_NOPOINTERFOCUS));
    let tpl = template(dialog_frame(f.title.as_bytes(), ID_MORE_DLG, cx, cy), v);
    run_dialog(owner, more_proc, &tpl, 0);
}

// ---- Source Directory ----

extern "C" fn source_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            dlg_msg(h, ID_ENTRY, 0x0143, 259, 0);
            set_item_text(h, ID_ENTRY, app().source.as_bytes());
            0
        }
        WM_COMMAND => {
            match lo(a) {
                DID_OK => {
                    let t = item_text(h, ID_ENTRY);
                    app().source = String::from_utf8_lossy(&t).trim().into();
                    unsafe { WinDismissDlg(h, DID_OK) };
                }
                ID_HELP => show_help(PANEL_INSTALL),
                _ => unsafe {
                    WinDismissDlg(h, DID_CANCEL);
                },
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

fn source_dialog(owner: u32) -> bool {
    let v = alloc::vec![
        label(b"Select the source drive and directory.", (8, 72, 224, 9), DT_LEFT),
        label(b"Source:", (8, 56, 40, 9), DT_LEFT),
        entry((50, 56, 180, 9), ID_ENTRY, 0),
        label(b"rs2's install CD or USB stick, or a directory with an", (8, 40, 224, 9), DT_LEFT),
        label(b"rs2 system's files.", (8, 30, 224, 9), DT_LEFT),
        button(b"~Install", (8, 4, 50), DID_OK, BS_DEFAULT),
        button(b"Cancel", (62, 4, 50), DID_CANCEL, 0),
        button(b"Help", (116, 4, 50), ID_HELP, BS_NOPOINTERFOCUS),
    ];
    let tpl = template(dialog_frame(b"Source Directory", ID_SOURCE_DLG, 240, 92), v);
    run_dialog(owner, source_proc, &tpl, 0) == DID_OK
}

// ---- The work ----

fn status(h: u32, t: &str) {
    set_item_text(h, ID_STATUS, t.as_bytes());
    unsafe { WinUpdateWindow(h) };
}

/// Install or remove what is selected; true when it is done.
fn go(h: u32) -> bool {
    let un = app().uninstall;
    let mut src = None;
    if un {
        let t = alloc::format!("Remove the selected components ({} bytes)?", selected_bytes());
        if message(h, t.as_bytes(), title(), MB_YESNO | MB_ICONQUESTION) != MBID_YES {
            return false;
        }
    } else {
        if selected_bytes() > comp::free_bytes() {
            message(h, b"There is not enough space on the boot drive for the selected components.", title(), MB_OK | MB_ERROR);
            return false;
        }
        loop {
            if !source_dialog(h) {
                return false;
            }
            match media::Source::open(&app().source) {
                Some(s) => {
                    src = Some(s);
                    break;
                }
                None => {
                    let t = alloc::format!("{} does not hold rs2's install files. Insert rs2's CD (or USB stick), or give a directory with an rs2 system's files.", app().source);
                    message(h, t.as_bytes(), b"Source Directory", MB_OK | MB_ERROR);
                }
            }
        }
    }
    let mut problems: Vec<String> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    for fi in 0..app().features.len() {
        for pi in 0..app().features[fi].parts.len() {
            let p = &app().features[fi].parts[pi];
            if !p.selected {
                continue;
            }
            let verb = if un { "Removing" } else { "Installing" };
            let mut progress = |f: &str| status(h, &alloc::format!("{verb} {}: {f}", p.title));
            let pr = if un { comp::uninstall(p, &mut progress) } else { comp::install(p, src.as_mut().unwrap(), &mut progress) };
            if pr.is_empty() {
                done.push(p.title.clone());
            }
            problems.extend(pr);
        }
    }
    status(h, "");
    comp::refresh(&mut app().features);
    for p in app().features.iter_mut().flat_map(|f| f.parts.iter_mut()) {
        p.selected = false;
    }
    let mut t = String::new();
    if !done.is_empty() {
        t.push_str(if un { "Removed: " } else { "Installed: " });
        t.push_str(&done.join(", "));
        t.push_str(".");
    }
    if !problems.is_empty() {
        if !t.is_empty() {
            t.push_str("\n\n");
        }
        for p in problems.iter().take(8) {
            t.push_str(p);
            t.push('\n');
        }
    }
    message(h, t.as_bytes(), title(), MB_OK | if problems.is_empty() { MB_INFORMATION } else { MB_ERROR });
    // Stay open with the new state (another round), as when it opened.
    let names: Vec<Vec<u8>> = app().features.iter().map(row_text).collect();
    for (i, n) in names.iter().enumerate() {
        set_item_text(h, ID_CHECK + i as u32, n);
    }
    update(h);
    false
}

fn program_name() -> Vec<u8> {
    let (mut tib, mut pib) = (core::ptr::null_mut(), core::ptr::null_mut());
    let mut buf = [0u8; 260];
    unsafe {
        os2::DosGetInfoBlocks(&mut tib, &mut pib);
        os2::DosQueryModuleName((*pib).hmte, buf.len() as u32, buf.as_mut_ptr());
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    buf[..n].to_ascii_uppercase()
}

fn main(s: &os2::Startup) -> u32 {
    // No hard-error pop-ups for empty drives while looking for the media.
    unsafe { os2::DosError(0) };
    let args = s.args().to_ascii_uppercase();
    let uninstall = program_name().ends_with(b"UNINSTAL.EXE") || args.windows(2).any(|w| w == b"/U");
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    let features = match comp::load() {
        Ok(f) => f,
        Err(e) => {
            message(HWND_DESKTOP, e.as_bytes(), if uninstall { b"Selective Uninstall" } else { b"Selective Install" }, MB_OK | MB_ERROR);
            return 1;
        }
    };
    let source = media::find().unwrap_or_else(|| String::from("A:\\"));
    unsafe {
        *core::ptr::addr_of_mut!(APP) = Some(App { uninstall, features, help: None, more: 0, source });
    }
    app().help = help::Help::create(hab, 0, b"WPHELP.HLP", title(), &[]);
    let tpl = main_template();
    let dlg = unsafe { WinCreateDlg(HWND_DESKTOP, 0, main_proc as *const () as u32, tpl.as_ptr(), 0) };
    if dlg != 0 {
        center(dlg);
        unsafe {
            WinShowWindow(dlg, 1);
            WinProcessDlg(dlg);
            WinDestroyWindow(dlg);
        }
    }
    unsafe {
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    0
}
