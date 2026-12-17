//! Windows' Fonts folder. Programs that read font files themselves
//! (WPF's text) want Arial, Times New Roman and Courier New there, as
//! every Windows has; the first time a program looks in the folder they
//! are made from rs2's Liberation fonts (PSFONTS), which measure the
//! same, under those names. The registry lists them as "Arial (rs2)"
//! (userland/registry), which the GDI passes over: PM has these faces.

use alloc::vec::Vec;

use crate::file::boot_drive;

const FONTS: [(&str, &str, &str, &str); 12] = [
    ("ARIAL", "LIBSANS", "Arial", "Regular"),
    ("ARIALBD", "LIBSANSB", "Arial", "Bold"),
    ("ARIALI", "LIBSANSI", "Arial", "Italic"),
    ("ARIALBI", "LIBSANBI", "Arial", "Bold Italic"),
    ("TIMES", "LIBSERIF", "Times New Roman", "Regular"),
    ("TIMESBD", "LIBSERFB", "Times New Roman", "Bold"),
    ("TIMESI", "LIBSERFI", "Times New Roman", "Italic"),
    ("TIMESBI", "LIBSRFBI", "Times New Roman", "Bold Italic"),
    ("COUR", "LIBMONO", "Courier New", "Regular"),
    ("COURBD", "LIBMONOB", "Courier New", "Bold"),
    ("COURI", "LIBMONOI", "Courier New", "Italic"),
    ("COURBI", "LIBMONBI", "Courier New", "Bold Italic"),
];

fn open(path: &str, flags: u32, mode: u32) -> Option<u32> {
    let p = alloc::format!("{path}\0");
    let (mut h, mut done) = (0u32, 0u32);
    (unsafe { os2::DosOpen(p.as_ptr(), &mut h, &mut done, 0, 0, flags, mode, core::ptr::null_mut()) } == 0).then_some(h)
}

fn read(path: &str) -> Option<Vec<u8>> {
    let h = open(path, 1, 0x20)?;
    let mut v = Vec::new();
    loop {
        let at = v.len();
        v.resize(at + 0x20000, 0);
        let mut got = 0u32;
        let rc = unsafe { os2::DosRead(h, v[at..].as_mut_ptr(), 0x20000, &mut got) };
        v.truncate(at + if rc == 0 { got as usize } else { 0 });
        if rc != 0 || got == 0 {
            break;
        }
    }
    unsafe { os2::DosClose(h) };
    (!v.is_empty()).then_some(v)
}

/// `path` (for OS/2) is about to be used: if it is the Fonts folder or
/// in it, the fonts are made where they are missing.
pub fn wanted(path: &[u8]) {
    use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static DONE: AtomicBool = AtomicBool::new(false);
    // Quickly: "\FONTS" somewhere.
    if DONE.load(Relaxed) || !path.windows(6).any(|w| w.eq_ignore_ascii_case(b"\\FONTS")) {
        return;
    }
    let mut dir = crate::misc::windows_dir();
    dir.extend_from_slice(b"\\Fonts");
    let path = path.strip_prefix(b"\\\\?\\").unwrap_or(path);
    if path.len() < dir.len() || !path[..dir.len()].eq_ignore_ascii_case(&dir) || path.get(dir.len()).is_some_and(|&c| c != b'\\') {
        return;
    }
    DONE.store(true, Relaxed);
    let Ok(dir) = alloc::string::String::from_utf8(dir) else { return };
    unsafe { os2::DosCreateDir(alloc::format!("{dir}\0").as_ptr(), core::ptr::null_mut()) };
    let drive = (b'A' + boot_drive() as u8 - 1) as char;
    for (name, from, family, style) in FONTS {
        let to = alloc::format!("{dir}\\{name}.TTF");
        if let Some(h) = open(&to, 1, 0x40) {
            unsafe { os2::DosClose(h) };
            continue;
        }
        let Some(f) = read(&alloc::format!("{drive}:\\PSFONTS\\{from}.TTF")).and_then(|f| sfntname::renamed(&f, family, style)) else { continue };
        // Made under another name first: another program may be looking.
        let tmp = alloc::format!("{dir}\\{name}.{:03X}", crate::process::GetCurrentProcessId() & 0xfff);
        let Some(h) = open(&tmp, 0x12, 0x11) else { return };
        let mut n = 0u32;
        let ok = unsafe { os2::DosWrite(h, f.as_ptr(), f.len() as u32, &mut n) } == 0 && n as usize == f.len();
        unsafe { os2::DosClose(h) };
        let (a, b) = (alloc::format!("{tmp}\0"), alloc::format!("{to}\0"));
        if !ok || unsafe { os2::DosMove(a.as_ptr(), b.as_ptr()) } != 0 {
            unsafe { os2::DosDelete(a.as_ptr()) };
        }
    }
}
