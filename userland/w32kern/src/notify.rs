//! Directory change notifications (FindFirstChangeNotification...).
//!
//! A notification handle is a manual-reset event. A watcher thread looks
//! at each watched directory twice a second (names, attributes, sizes and
//! write times, and its subdirectories' with `subtree`) and signals the
//! event when it differs from the last look. FindNextChangeNotification
//! resets the event for the next change. Delphi 7's D7REG waits on one
//! for its licence folder.

use alloc::string::String;
use alloc::vec::Vec;

use crate::Global;

struct Watch {
    handle: u32,
    dir: String,
    subtree: bool,
    filter: u32,
    seen: u64,
}

static WATCHES: Global<Vec<Watch>> = Global::new(Vec::new());
static THREAD: Global<bool> = Global::new(false);

const INVALID_HANDLE_VALUE: u32 = 0xFFFF_FFFF;
/// FILE_NOTIFY_CHANGE_LAST_ACCESS: not looked at.
const FILTERS: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x40 | 0x100;

/// FNV-1a over what the filter asks about, for every entry below `dir`.
fn look(dir: &str, subtree: bool, filter: u32, depth: u32, h: &mut u64) {
    let mut fd = [0u8; 320];
    let spec = crate::z(alloc::format!("{}\\*", dir.trim_end_matches('\\')).as_bytes());
    let f = unsafe { crate::file::FindFirstFileA(spec.as_ptr(), fd.as_mut_ptr()) };
    if f == INVALID_HANDLE_VALUE as usize {
        return;
    }
    let mut mix = |b: &[u8]| {
        for &c in b {
            *h = (*h ^ c as u64).wrapping_mul(0x100_0000_01b3);
        }
    };
    let mut subdirs = Vec::new();
    loop {
        let name_len = fd[44..304].iter().position(|&c| c == 0).unwrap_or(260);
        let name = &fd[44..44 + name_len];
        if name != b"." && name != b".." {
            let attrs = u32::from_le_bytes(fd[0..4].try_into().unwrap());
            let is_dir = attrs & 0x10 != 0;
            // Names (FILE_NOTIFY_CHANGE_FILE_NAME / DIR_NAME).
            if filter & if is_dir { 0x2 } else { 0x1 } != 0 || filter & 0x3 != 0 {
                mix(name);
            }
            if filter & 0x4 != 0 {
                mix(&fd[0..4]);
            }
            if filter & 0x8 != 0 && !is_dir {
                mix(&fd[28..36]);
            }
            if filter & 0x10 != 0 {
                mix(&fd[20..28]);
            }
            if filter & 0x40 != 0 {
                mix(&fd[4..12]);
            }
            mix(b"\0");
            if is_dir && subtree && depth < 16 {
                subdirs.push(alloc::format!("{}\\{}", dir.trim_end_matches('\\'), String::from_utf8_lossy(name)));
            }
        }
        if unsafe { crate::file::FindNextFileA(f as u32, fd.as_mut_ptr()) } == 0 {
            break;
        }
    }
    crate::file::FindClose(f as u32);
    for d in subdirs {
        look(&d, true, filter, depth + 1, h);
    }
}

fn snapshot(dir: &str, subtree: bool, filter: u32) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    look(dir, subtree, filter, 0, &mut h);
    h
}

extern "C" fn rs2_w32_change_watcher(_: u32) {
    loop {
        unsafe { os2::DosSleep(500) };
        let list: Vec<(u32, String, bool, u32)> = WATCHES.with(|w| w.iter().map(|w| (w.handle, w.dir.clone(), w.subtree, w.filter)).collect());
        for (handle, dir, subtree, filter) in list {
            let now = snapshot(&dir, subtree, filter);
            let changed = WATCHES.with(|w| match w.iter_mut().find(|w| w.handle == handle) {
                Some(w) if w.seen != now => {
                    w.seen = now;
                    true
                }
                _ => false,
            });
            if changed {
                crate::sync::SetEvent(handle);
            }
        }
    }
}

fn start_watcher() {
    let start = THREAD.with(|t| !core::mem::replace(t, true));
    if start {
        let mut t = 0u32;
        let entry: os2::ThreadFn = unsafe { core::mem::transmute(rs2_w32_change_watcher as *const ()) };
        unsafe { os2::DosCreateThread(&mut t, entry, 0, 2, 0x1_0000) };
    }
}

fn first(dir: String, subtree: bool, filter: u32) -> u32 {
    let d = crate::z(dir.as_bytes());
    let attrs = unsafe { crate::file::GetFileAttributesA(d.as_ptr()) };
    if attrs == INVALID_HANDLE_VALUE || attrs & 0x10 == 0 || filter & FILTERS == 0 {
        crate::misc::SetLastError(if attrs == INVALID_HANDLE_VALUE { 3 } else { 87 });
        return INVALID_HANDLE_VALUE;
    }
    let handle = crate::sync::CreateEventA(0, 1, 0, core::ptr::null());
    if handle == 0 {
        return INVALID_HANDLE_VALUE;
    }
    let seen = snapshot(&dir, subtree, filter);
    if crate::file::file_trace() {
        crate::trace(alloc::format!("w32: change notification on {dir} (subtree {subtree}, filter {filter:#x})").as_bytes());
    }
    WATCHES.with(|w| w.push(Watch { handle: handle as u32, dir, subtree, filter, seen }));
    start_watcher();
    handle as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindFirstChangeNotificationA(dir: *const u8, subtree: i32, filter: u32) -> usize {
    if dir.is_null() {
        crate::misc::SetLastError(87);
        return crate::handle(INVALID_HANDLE_VALUE);
    }
    let d = String::from_utf8_lossy(unsafe { crate::cstr(dir) }).into_owned();
    crate::handle(first(d, subtree != 0, filter))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindFirstChangeNotificationW(dir: *const u16, subtree: i32, filter: u32) -> usize {
    if dir.is_null() {
        crate::misc::SetLastError(87);
        return crate::handle(INVALID_HANDLE_VALUE);
    }
    let d = String::from_utf8_lossy(&crate::text::from_wide(unsafe { crate::wstr(dir) })).into_owned();
    crate::handle(first(d, subtree != 0, filter))
}

/// The next change: the event is reset; one that came since the last look
/// signals it again at the next.
#[unsafe(no_mangle)]
pub extern "stdcall" fn FindNextChangeNotification(h: u32) -> i32 {
    if !WATCHES.with(|w| w.iter().any(|w| w.handle == h)) {
        crate::misc::SetLastError(6);
        return 0;
    }
    crate::sync::ResetEvent(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindCloseChangeNotification(h: u32) -> i32 {
    let had = WATCHES.with(|w| {
        let n = w.len();
        w.retain(|w| w.handle != h);
        n != w.len()
    });
    if !had {
        crate::misc::SetLastError(6);
        return 0;
    }
    crate::handles::CloseHandle(h)
}
