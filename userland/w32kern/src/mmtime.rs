//! WINMM's time functions: timeGetTime and the multimedia timers (a
//! thread each, which waits for the timer's time or its end). The rest of
//! WINMM is W32STUB's.

use alloc::vec::Vec;

use crate::{fail, handles, sync, Global};

const TIMERR_NOCANDO: u32 = 97;
const TIME_PERIODIC: u32 = 1;
const TIME_CALLBACK_EVENT_SET: u32 = 0x10;
const TIME_CALLBACK_EVENT_PULSE: u32 = 0x20;

struct Timer {
    id: u32,
    /// An event: set to end the timer.
    end: u32,
    delay: u32,
    callback: u32,
    user: u32,
    flags: u32,
}

static TIMERS: Global<(u32, Vec<Timer>)> = Global::new((0, Vec::new()));

#[unsafe(no_mangle)]
pub extern "stdcall" fn timeGetTime() -> u32 {
    crate::time::GetTickCount()
}

/// MMTIME: wType TIME_MS (1), the milliseconds.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn timeGetSystemTime(t: *mut u32, cb: u32) -> u32 {
    if t.is_null() || cb < 8 {
        return TIMERR_NOCANDO;
    }
    unsafe {
        t.write(1);
        t.add(1).write(timeGetTime());
    }
    0
}

/// TIMECAPS: periods of 1 ms to 1000 s.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn timeGetDevCaps(caps: *mut u32, cb: u32) -> u32 {
    if caps.is_null() || cb < 8 {
        return TIMERR_NOCANDO;
    }
    unsafe {
        caps.write(1);
        caps.add(1).write(1_000_000);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn timeBeginPeriod(ms: u32) -> u32 {
    if ms == 0 { TIMERR_NOCANDO } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn timeEndPeriod(ms: u32) -> u32 {
    if ms == 0 { TIMERR_NOCANDO } else { 0 }
}

/// A timer's thread. Each tick is a delay after the last was due, not
/// after its callback returned.
extern "stdcall" fn run(id: u32) -> u32 {
    let find = || TIMERS.with(|(_, v)| v.iter().find(|t| t.id == id).map(|t| (t.end, t.delay, t.callback, t.user, t.flags)));
    let Some((end, delay, callback, user, flags)) = find() else { return 0 };
    let mut due = timeGetTime().wrapping_add(delay);
    loop {
        let left = (due.wrapping_sub(timeGetTime()) as i32).max(0) as u32;
        if sync::WaitForSingleObject(end, left) != sync::WAIT_TIMEOUT || find().is_none() {
            break;
        }
        if flags & TIME_CALLBACK_EVENT_SET != 0 {
            sync::SetEvent(callback);
        } else if flags & TIME_CALLBACK_EVENT_PULSE != 0 {
            sync::PulseEvent(callback);
        } else {
            let f: extern "stdcall" fn(u32, u32, u32, u32, u32) = unsafe { core::mem::transmute(callback as usize) };
            f(id, 0, user, 0, 0);
        }
        if flags & TIME_PERIODIC == 0 {
            TIMERS.with(|(_, v)| v.retain(|t| t.id != id));
            break;
        }
        due = due.wrapping_add(delay);
    }
    handles::CloseHandle(end);
    0
}

/// timeSetEvent(delay, resolution, callback, user, flags): the timer's
/// ID, 0 if there is none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn timeSetEvent(delay: u32, _res: u32, callback: u32, user: u32, flags: u32) -> u32 {
    if delay == 0 || delay > 1_000_000 || callback == 0 {
        return 0;
    }
    let end = unsafe { sync::CreateEventA(0, 1, 0, core::ptr::null()) };
    if end == 0 {
        return 0;
    }
    let id = TIMERS.with(|(last, v)| {
        *last = last.wrapping_add(1).max(1);
        v.push(Timer { id: *last, end, delay, callback, user, flags });
        *last
    });
    let h = sync::CreateThread(0, 0, run as *const () as u32, id, 0, core::ptr::null_mut());
    if h == 0 {
        TIMERS.with(|(_, v)| v.retain(|t| t.id != id));
        handles::CloseHandle(end);
        return fail(crate::err::NOT_ENOUGH_MEMORY, 0);
    }
    handles::CloseHandle(h);
    id
}

/// The thread closes the event.
#[unsafe(no_mangle)]
pub extern "stdcall" fn timeKillEvent(id: u32) -> u32 {
    TIMERS.with(|(_, v)| match v.iter().position(|t| t.id == id) {
        Some(i) => {
            sync::SetEvent(v.remove(i).end);
            0
        }
        // MMSYSERR_INVALPARAM
        None => 11,
    })
}
