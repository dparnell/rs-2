//! The time functions: timeGetTime and the multimedia timers (a thread
//! each, which waits for the timer's time or its end).

use alloc::vec::Vec;

use crate::host::*;
use crate::sys::*;

const TIMERR_NOCANDO: u32 = 97;
const TIME_PERIODIC: u32 = 1;
const TIME_CALLBACK_EVENT_SET: u32 = 0x10;
const TIME_CALLBACK_EVENT_PULSE: u32 = 0x20;

struct Timer {
    id: u32,
    /// Posted to end the timer.
    end: Event,
    delay: u32,
    callback: usize,
    user: usize,
    flags: u32,
}

static TIMERS: Global<(u32, Vec<Timer>)> = Global::new((0, Vec::new()));

#[unsafe(no_mangle)]
pub extern "stdcall" fn timeGetTime() -> u32 {
    GetTickCount()
}

/// MMTIME: wType TIME_MS (1), the milliseconds.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn timeGetSystemTime(t: usize, cb: u32) -> u32 {
    if t == 0 || cb < 8 {
        return TIMERR_NOCANDO;
    }
    wr(t, 0, 1);
    wr(t, 4, timeGetTime());
    0
}

/// TIMECAPS: periods of 1 ms to 1000 s.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn timeGetDevCaps(caps: usize, cb: u32) -> u32 {
    if caps == 0 || cb < 8 {
        return TIMERR_NOCANDO;
    }
    wr(caps, 0, 1);
    wr(caps, 4, 1_000_000);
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
extern "stdcall" fn run(id: usize) -> u32 {
    let id = id as u32;
    urgent();
    let find = || TIMERS.with(|(_, v)| v.iter().find(|t| t.id == id).map(|t| (t.end, t.delay, t.callback, t.user, t.flags)));
    let Some((end, delay, callback, user, flags)) = find() else { return 0 };
    let mut due = timeGetTime().wrapping_add(delay);
    loop {
        let left = (due.wrapping_sub(timeGetTime()) as i32).max(0) as u32;
        if end.wait(left) || find().is_none() {
            break;
        }
        if flags & CALL16 != 0 {
            host16(HOST_CALL, callback as u32, id, 0, user as u32, 0, 0);
        } else if flags & TIME_CALLBACK_EVENT_SET != 0 {
            unsafe { SetEvent(callback as u32) };
        } else if flags & TIME_CALLBACK_EVENT_PULSE != 0 {
            unsafe { PulseEvent(callback as u32) };
        } else {
            let f: extern "stdcall" fn(u32, u32, usize, usize, usize) = unsafe { core::mem::transmute(callback) };
            f(id, 0, user, 0, 0);
        }
        if flags & TIME_PERIODIC == 0 {
            TIMERS.with(|(_, v)| v.retain(|t| t.id != id));
            break;
        }
        due = due.wrapping_add(delay);
        // Far behind (the program was stopped): do not catch up.
        if timeGetTime().wrapping_sub(due) as i32 > 500 {
            due = timeGetTime();
        }
    }
    end.close();
    0
}

/// timeSetEvent(delay, resolution, callback, user, flags): the timer's
/// ID, 0 if there is none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn timeSetEvent(delay: u32, _res: u32, callback: usize, user: usize, flags: u32) -> u32 {
    if delay == 0 || delay > 1_000_000 || callback == 0 {
        return 0;
    }
    let end = Event::new();
    let id = TIMERS.with(|(last, v)| {
        // 16 bits, for 16-bit programs.
        loop {
            *last = (*last + 1) & 0xffff;
            if *last != 0 && !v.iter().any(|t| t.id == *last) {
                break;
            }
        }
        v.push(Timer { id: *last, end, delay, callback, user, flags });
        *last
    });
    if !spawn(run, id as usize) {
        TIMERS.with(|(_, v)| v.retain(|t| t.id != id));
        end.close();
        return 0;
    }
    id
}

/// The thread closes the event.
#[unsafe(no_mangle)]
pub extern "stdcall" fn timeKillEvent(id: u32) -> u32 {
    TIMERS.with(|(_, v)| match v.iter().position(|t| t.id == id) {
        Some(i) => {
            v.remove(i).end.post();
            0
        }
        None => crate::err::INVALPARAM,
    })
}
