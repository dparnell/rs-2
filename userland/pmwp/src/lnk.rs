//! Windows shortcuts (.lnk files, crates/shlink) on the desktop: opening
//! one runs its target (a program, with the shortcut's arguments and
//! working directory) or opens it (a folder or document, as its object
//! does). The icon is PMWIN's (the target's, or the shortcut's icon
//! location). Win32 installers make them (W32SHELL's ShellLink). The
//! Shortcut settings page edits the target, its parameters and working
//! directory, and the comment.

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::launch;
use crate::obj::{self, OPEN_DEFAULT};
use crate::pm::*;
use crate::util::*;
use crate::util::{cstr, z};
use crate::wps;

/// Whether a file is a shortcut (by its name).
pub fn is_shortcut(path: &[u8]) -> bool {
    extension(path) == b"LNK"
}

/// The title of a file called `name`: a shortcut's goes without its
/// `.lnk`, as Windows shows it. (The name string in the file is no title:
/// installers put a comment there, "Create and edit text and graphics in
/// letters, reports..." in Word's.)
pub fn shown_name(path: &[u8], mut name: Vec<u8>) -> Vec<u8> {
    if is_shortcut(path) && is_shortcut(&name) && name.len() > 4 {
        name.truncate(name.len() - 4);
    }
    name
}

/// The file name for the title given to the file at `path`: a shortcut
/// keeps its extension, which its title does not show.
pub fn file_name(path: &[u8], title: &[u8]) -> Vec<u8> {
    let mut n = title.to_vec();
    if is_shortcut(path) && !is_shortcut(title) {
        n.extend_from_slice(b".lnk");
    }
    n
}

fn read(path: &[u8]) -> Option<Vec<u8>> {
    let c = z(path);
    let (mut hf, mut act) = (0u32, 0u32);
    // Open if it exists; deny none, read only.
    if unsafe { os2::DosOpen(c.as_ptr(), &mut hf, &mut act, 0, 0, 0x01, 0x40, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut buf = alloc::vec![0u8; 64 * 1024];
    let mut n = 0u32;
    let rc = unsafe { os2::DosRead(hf, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
    unsafe { os2::DosClose(hf) };
    buf.truncate(n as usize);
    (rc == 0).then_some(buf)
}

fn env(name: &[u8]) -> Option<Vec<u8>> {
    for n in [name.to_vec(), name.to_ascii_uppercase()] {
        let c = z(&n);
        let mut v: *const u8 = core::ptr::null();
        if unsafe { os2::DosScanEnv(c.as_ptr(), &mut v) } == 0 && !v.is_null() {
            return Some(cstr(v).to_vec());
        }
    }
    None
}

fn write(path: &[u8], data: &[u8]) -> bool {
    let c = z(path);
    let (mut hf, mut act) = (0u32, 0u32);
    // Replace or create; deny write, write only.
    if unsafe { os2::DosOpen(c.as_ptr(), &mut hf, &mut act, 0, 0, 0x12, 0x21, core::ptr::null_mut()) } != 0 {
        return false;
    }
    let mut n = 0u32;
    let ok = unsafe { os2::DosWrite(hf, data.as_ptr(), data.len() as u32, &mut n) } == 0 && n as usize == data.len();
    unsafe { os2::DosClose(hf) };
    ok
}

/// The shortcut as it is in its file (%NAME%s as they are).
pub fn link_of(path: &[u8]) -> Option<shlink::Link> {
    shlink::parse(&read(path)?)
}

/// The shortcut's target, arguments and working directory, with their
/// %NAME%s filled in.
pub fn target(path: &[u8]) -> Option<shlink::Link> {
    let mut l = link_of(path)?;
    let boot = crate::desktop::boot_drive();
    for s in [&mut l.path, &mut l.args, &mut l.dir, &mut l.icon] {
        *s = shlink::expand_env(s, env, boot);
    }
    Some(l)
}

fn owner() -> u32 {
    crate::view::wins().iter().find(|w| w.desktop).map_or(HWND_DESKTOP, |w| w.frame)
}

/// Open a shortcut (the data file's default view).
pub fn open(obj: usize, path: &[u8]) {
    let title = obj::title(obj);
    let Some(l) = target(path) else {
        message(owner(), b"This is not a shortcut that rs2 can read.", &title, MB_OK | MB_ERROR);
        return;
    };
    if l.path.is_empty() || !file_exists(&l.path) {
        let mut t = b"The shortcut's target is not there:\n\n".to_vec();
        t.extend_from_slice(if l.path.is_empty() { b"(none)" } else { &l.path });
        message(owner(), &t, &title, MB_OK | MB_ERROR);
        return;
    }
    if !is_dir(&l.path) && matches!(extension(&l.path).as_slice(), b"EXE" | b"COM" | b"CMD" | b"BAT") {
        let dir = if l.dir.is_empty() { split_path(&l.path).0 } else { l.dir.clone() };
        // The shortcut's "Run" state: STARTDATA PgmControl, which an
        // OS/2 program's window (PMWIN, PMVIOWIN) and a Win32 program's
        // STARTUPINFO (W32KERN) follow.
        let control = match l.show {
            3 => 2,              // SSF_CONTROL_MAXIMIZE
            2 | 6 | 7 | 11 => 4, // SSF_CONTROL_MINIMIZE
            _ => 0,
        };
        launch::start_ctl(&l.path, &l.args, &dir, &title, launch::PROG_DEFAULT, b"", control);
        return;
    }
    // A folder or a document: as its own object opens.
    let o = wps::object_from_path(&l.path);
    if o != 0 {
        obj::call(m::WPObject::wpViewObject, &[o, 0, OPEN_DEFAULT as usize, 0]);
    }
}

// ---- The Shortcut settings page ----

const ID_TARGET: u16 = 480;
const ID_ARGS: u16 = 481;
const ID_DIR: u16 = 482;
const ID_DESC: u16 = 483;
const FIELDS: [u16; 4] = [ID_TARGET, ID_ARGS, ID_DIR, ID_DESC];
/// The "Run" radio buttons and the show states (SW_*) they stand for:
/// normal window, maximized, minimized.
const RUNS: [(u16, i32); 3] = [(484, 1), (485, 3), (486, 7)];

/// The radio button for a show state (the minimized ones are one).
fn run_button(show: i32) -> u16 {
    match show {
        3 => RUNS[1].0,
        2 | 6 | 7 | 11 => RUNS[2].0,
        _ => RUNS[0].0,
    }
}

fn field(l: &mut shlink::Link, id: u16) -> &mut Vec<u8> {
    match id {
        ID_TARGET => &mut l.path,
        ID_ARGS => &mut l.args,
        ID_DIR => &mut l.dir,
        _ => &mut l.desc,
    }
}

extern "C" fn page_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            unsafe { WinSetWindowULong(h, QWL_USER, b) };
            let mut l = wps::path_of(b as usize).and_then(|p| link_of(&p)).unwrap_or_default();
            for id in FIELDS {
                unsafe { WinSendDlgItemMsg(h, id as u32, EM_SETTEXTLIMIT, 259, 0) };
                set_item_text(h, id as u32, field(&mut l, id));
            }
            crate::setup::check(h, run_button(l.show), true);
            0
        }
        WM_DESTROY => {
            let o = unsafe { WinQueryWindowULong(h, QWL_USER) } as usize;
            if let Some(p) = (o != 0).then(|| wps::path_of(o)).flatten() {
                save(o, &p, h);
            }
            unsafe { WinDefDlgProc(h, msg, a, b) }
        }
        WM_COMMAND => 0,
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

/// Write the page's fields into the .lnk file when they changed; a new
/// target brings its icon.
fn save(o: usize, path: &[u8], h: u32) {
    let old = link_of(path);
    let mut l = old.clone().unwrap_or_default();
    for id in FIELDS {
        *field(&mut l, id) = item_text(h, id as u32).trim_ascii().to_vec();
    }
    // A state the page has no button for stays as it is.
    if let Some(&(_, s)) = RUNS.iter().find(|r| crate::setup::checked(h, r.0)) {
        if run_button(l.show) != run_button(s) {
            l.show = s;
        }
    }
    if old.as_ref() == Some(&l) {
        return;
    }
    if old.is_none() && l.path.is_empty() {
        return;
    }
    if l.show == 0 {
        l.show = 1;
    }
    let new_target = old.as_ref().is_none_or(|x| x.path != l.path || x.icon != l.icon);
    if !write(path, &shlink::build(&l)) {
        message(owner(), b"The shortcut could not be saved.", &obj::title(o), MB_OK | MB_ERROR);
        return;
    }
    if new_target {
        obj::d(o).icon = 0;
        obj::d(o).no_icon = false;
        crate::view::changed(o);
    }
}

/// A data file's Shortcut page, when it is a shortcut.
pub fn add_page(o: usize, nb: u32) {
    let Some(p) = wps::path_of(o) else { return };
    if !is_shortcut(&p) {
        return;
    }
    // ES_AUTOSCROLL | ES_MARGIN
    let entry = |y: i16, id: u16| item(WC_ENTRYFIELD, b"", WS_VISIBLE | WS_TABSTOP | WS_GROUP | 0x0004 | 0x0008, (8, y, 220, 8), id);
    let tpl = template(crate::book::page_frame(), alloc::vec![
        crate::book::label(b"Target (a program, folder or document):", (6, 106, 224)),
        entry(96, ID_TARGET),
        crate::book::label(b"Parameters:", (6, 82, 224)),
        entry(72, ID_ARGS),
        crate::book::label(b"Working directory:", (6, 58, 224)),
        entry(48, ID_DIR),
        crate::book::label(b"Comment:", (6, 34, 224)),
        entry(24, ID_DESC),
        crate::book::label(b"Run:", (6, 8, 22)),
        crate::setup::radio(b"Normal window", (30, 7, 66), RUNS[0].0, true),
        crate::setup::radio(b"Maximized", (98, 7, 56), RUNS[1].0, false),
        crate::setup::radio(b"Minimized", (156, 7, 56), RUNS[2].0, false),
    ]);
    let page = crate::book::make_page(nb, page_proc, &tpl, o);
    if page != 0 {
        crate::book::insert(o, nb, page, b"~Shortcut\0");
    }
}
