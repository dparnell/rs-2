//! Windows shortcuts (.lnk files, crates/shlink) on the desktop: opening
//! one runs its target (a program, with the shortcut's arguments and
//! working directory) or opens it (a folder or document, as its object
//! does). The icon is PMWIN's (the target's, or the shortcut's icon
//! location). Win32 installers make them (W32SHELL's ShellLink).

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

/// The shortcut's target, arguments and working directory, with their
/// %NAME%s filled in.
pub fn target(path: &[u8]) -> Option<shlink::Link> {
    let mut l = shlink::parse(&read(path)?)?;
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
    let mut title = obj::title(obj);
    if title.len() > 4 && is_shortcut(&title) {
        title.truncate(title.len() - 4);
    }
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
        launch::start(&l.path, &l.args, &dir, &title, launch::PROG_DEFAULT);
        return;
    }
    // A folder or a document: as its own object opens.
    let o = wps::object_from_path(&l.path);
    if o != 0 {
        obj::call(m::WPObject::wpViewObject, &[o, 0, OPEN_DEFAULT as usize, 0]);
    }
}
