//! The event log: an event source is a handle, and its reports go to the
//! kernel log ("w32adv: event 1000 from Source: strings").

use alloc::vec::Vec;

use crate::{cstr, from_wide, wstr, TRUE};

/// The handle of every event source.
const SOURCE: u32 = 0x7ead_0002;

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterEventSourceA(_server: usize, _source: usize) -> usize {
    crate::handle(SOURCE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterEventSourceW(_server: usize, _source: usize) -> usize {
    crate::handle(SOURCE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeregisterEventSource(_h: u32) -> i32 {
    TRUE
}

fn report(id: u32, strings: Vec<Vec<u8>>) {
    let mut line = alloc::format!("w32adv: event {}:", id & 0xffff).into_bytes();
    for s in strings {
        line.push(b' ');
        line.extend_from_slice(&s);
    }
    crate::trace(&line);
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReportEventA(_h: u32, _ty: u32, _cat: u32, id: u32, _sid: usize, n: u32, _size: u32, strings: *const *const u8, _data: usize) -> i32 {
    let v = (0..(n & 0xffff) as usize).filter(|_| !strings.is_null()).map(|i| unsafe { cstr(*strings.add(i)) }.to_vec()).collect();
    report(id, v);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReportEventW(_h: u32, _ty: u32, _cat: u32, id: u32, _sid: usize, n: u32, _size: u32, strings: *const *const u16, _data: usize) -> i32 {
    let v = (0..(n & 0xffff) as usize).filter(|_| !strings.is_null()).map(|i| from_wide(unsafe { wstr(*strings.add(i)) })).collect();
    report(id, v);
    TRUE
}

// ---- Reading the event log: rs2 keeps none, so each log is empty ----

/// The handle of every opened log.
const LOG: u32 = 0x7ead_0003;

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenEventLogA(_server: usize, _source: usize) -> usize {
    crate::handle(LOG)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenEventLogW(_server: usize, _source: usize) -> usize {
    crate::handle(LOG)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenBackupEventLogA(_server: usize, _file: usize) -> usize {
    crate::handle(LOG)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenBackupEventLogW(_server: usize, _file: usize) -> usize {
    crate::handle(LOG)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseEventLog(_h: u32) -> i32 {
    TRUE
}

/// ReadEventLog: no records (ERROR_HANDLE_EOF).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadEventLogA(_h: u32, _flags: u32, _offset: u32, _buf: usize, _size: u32, read: *mut u32, needed: *mut u32) -> i32 {
    unsafe {
        for p in [read, needed] {
            if !p.is_null() {
                *p = 0;
            }
        }
    }
    crate::fail(38, crate::FALSE)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadEventLogW(h: u32, flags: u32, offset: u32, buf: usize, size: u32, read: *mut u32, needed: *mut u32) -> i32 {
    unsafe { ReadEventLogA(h, flags, offset, buf, size, read, needed) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNumberOfEventLogRecords(_h: u32, n: *mut u32) -> i32 {
    if !n.is_null() {
        unsafe { *n = 0 };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetOldestEventLogRecord(_h: u32, n: *mut u32) -> i32 {
    if !n.is_null() {
        unsafe { *n = 0 };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ClearEventLogA(_h: u32, _backup: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ClearEventLogW(_h: u32, _backup: usize) -> i32 {
    TRUE
}

/// BackupEventLog: nothing to back up; refused (ERROR_ACCESS_DENIED)
/// rather than leaving no file behind silently.
#[unsafe(no_mangle)]
pub extern "stdcall" fn BackupEventLogA(_h: u32, _file: usize) -> i32 {
    crate::fail(5, crate::FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BackupEventLogW(_h: u32, _file: usize) -> i32 {
    crate::fail(5, crate::FALSE)
}
