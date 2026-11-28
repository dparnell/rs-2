//! The event log: an event source is a handle, and its reports go to the
//! kernel log ("w32adv: event 1000 from Source: strings").

use alloc::vec::Vec;

use crate::{cstr, from_wide, wstr, TRUE};

/// The handle of every event source.
const SOURCE: u32 = 0x7ead_0002;

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterEventSourceA(_server: u32, _source: u32) -> u32 {
    SOURCE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterEventSourceW(_server: u32, _source: u32) -> u32 {
    SOURCE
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
pub unsafe extern "stdcall" fn ReportEventA(_h: u32, _ty: u32, _cat: u32, id: u32, _sid: u32, n: u32, _size: u32, strings: *const *const u8, _data: u32) -> i32 {
    let v = (0..(n & 0xffff) as usize).filter(|_| !strings.is_null()).map(|i| unsafe { cstr(*strings.add(i)) }.to_vec()).collect();
    report(id, v);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReportEventW(_h: u32, _ty: u32, _cat: u32, id: u32, _sid: u32, n: u32, _size: u32, strings: *const *const u16, _data: u32) -> i32 {
    let v = (0..(n & 0xffff) as usize).filter(|_| !strings.is_null()).map(|i| from_wide(unsafe { wstr(*strings.add(i)) })).collect();
    report(id, v);
    TRUE
}
