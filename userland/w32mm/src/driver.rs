//! Installable drivers: there are none to open. And WINMM's odds and
//! ends: its version, its tasks (threads by another name).

use crate::sys::*;

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmsystemGetVersion() -> u32 {
    0x0500
}

macro_rules! none {
    ($($n:ident($($a:ident),*);)*) => { $(
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $n($($a: usize),*) -> usize { $(let _ = $a;)* 0 }
    )* };
}

none! {
    OpenDriver(name, section, p2);
    CloseDriver(h, p1, p2);
    SendDriverMessage(h, m, p1, p2);
    DrvGetModuleHandle(h);
    GetDriverModuleHandle(h);
}

/// DefDriverProc: 1 for the messages a driver need not know.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DefDriverProc(_id: usize, _h: u32, m: u32, _p1: usize, _p2: usize) -> usize {
    // DRV_LOAD, ENABLE, OPEN, CLOSE, DISABLE, FREE; INSTALL, REMOVE.
    matches!(m, 1..=6 | 9 | 10) as usize
}

/// DriverCallback(callback, flags, device, message, user, p1, p2).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DriverCallback(f: usize, fl: u32, h: u32, m: u32, user: usize, p1: usize, p2: usize) -> u32 {
    use crate::host::*;
    // DCB_*: the types without their shift.
    Callback::new(f, user, (fl & 7) << 16).tell(h, m, p1, p2);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmGetCurrentTask() -> u32 {
    unsafe { GetCurrentThreadId() }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mmTaskYield() {
    unsafe { DosSleep(0) };
}
