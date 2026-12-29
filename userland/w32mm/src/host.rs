//! Telling the program: by a message to a window or a thread, an event,
//! or a call of its function.
//!
//! For a 16-bit program WIN16 does all of it, through the function it
//! gives [`Rs2MmSetHost`]: the handles, far pointers and procedures are
//! 16-bit ones.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::sys::*;

pub const CALLBACK_TYPEMASK: u32 = 0x7_0000;
pub const CALLBACK_NULL: u32 = 0;
pub const CALLBACK_WINDOW: u32 = 0x1_0000;
pub const CALLBACK_THREAD: u32 = 0x2_0000;
pub const CALLBACK_FUNCTION: u32 = 0x3_0000;
pub const CALLBACK_EVENT: u32 = 0x5_0000;
/// Beside a callback's type: a 16-bit program's.
pub const CALL16: u32 = 0x8000_0000;

/// What WIN16's function is asked: a message to a window (`f`) or task,
/// a call of a driver callback (`f`: word, word, long, long, long), a
/// call of an I/O procedure (`f`: long, word, long, long).
pub const HOST_WINDOW: u32 = 1;
pub const HOST_TASK: u32 = 2;
pub const HOST_CALL: u32 = 3;
pub const HOST_IOPROC: u32 = 4;
/// The file of the sound `f` (WIN.INI's [sounds], Windows' directory),
/// to the 260 bytes at `a`; 0 if there is none.
pub const HOST_SOUND: u32 = 5;

type Host = extern "C" fn(what: u32, f: u32, a: u32, b: u32, c: u32, d: u32, e: u32) -> u32;

static HOST: AtomicU32 = AtomicU32::new(0);

#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmSetHost(f: u32) {
    HOST.store(f, Ordering::Release);
}

/// Whether this is a Windows task (WIN16 made itself known).
pub fn win16() -> bool {
    HOST.load(Ordering::Acquire) != 0
}

pub fn host16(what: u32, f: u32, a: u32, b: u32, c: u32, d: u32, e: u32) -> u32 {
    let h = HOST.load(Ordering::Acquire);
    if h == 0 {
        return 0;
    }
    let h: Host = unsafe { core::mem::transmute(h as usize) };
    h(what, f, a, b, c, d, e)
}

/// Whom a device tells: the callback, its type (with [`CALL16`]) and the
/// program's own value.
#[derive(Clone, Copy, Default)]
pub struct Callback {
    pub f: usize,
    pub flags: u32,
    pub inst: usize,
}

impl Callback {
    pub fn new(f: usize, inst: usize, flags: u32) -> Callback {
        Callback { f, inst, flags: flags & (CALLBACK_TYPEMASK | CALL16) }
    }

    /// Whether an open with this callback can be: a window that is one.
    pub fn valid(&self) -> bool {
        match self.flags & CALLBACK_TYPEMASK {
            CALLBACK_WINDOW => unsafe { IsWindow(self.f as u32) != 0 },
            CALLBACK_FUNCTION => self.f != 0,
            _ => true,
        }
    }

    /// `p1` is a message's lParam.
    pub fn tell(&self, handle: u32, msg: u32, p1: usize, p2: usize) {
        let kind = self.flags & CALLBACK_TYPEMASK;
        if self.flags & CALL16 != 0 {
            let what = match kind {
                CALLBACK_WINDOW => HOST_WINDOW,
                CALLBACK_THREAD => HOST_TASK,
                CALLBACK_FUNCTION => HOST_CALL,
                _ => return,
            };
            if what == HOST_CALL {
                host16(what, self.f as u32, handle, msg, self.inst as u32, p1 as u32, p2 as u32);
            } else {
                host16(what, self.f as u32, msg, handle, p1 as u32, 0, 0);
            }
            return;
        }
        unsafe {
            match kind {
                CALLBACK_WINDOW => {
                    PostMessageA(self.f as u32, msg, crate::handle(handle), p1);
                }
                CALLBACK_THREAD => {
                    PostThreadMessageA(self.f as u32, msg, crate::handle(handle), p1);
                }
                CALLBACK_FUNCTION if self.f != 0 => {
                    let f: extern "stdcall" fn(usize, u32, usize, usize, usize) = core::mem::transmute(self.f);
                    f(crate::handle(handle), msg, self.inst, p1, p2);
                }
                CALLBACK_EVENT => {
                    SetEvent(self.f as u32);
                }
                _ => {}
            }
        }
    }
}

/// The flat address of a 16:16 one.
pub fn flat(far: u32) -> u32 {
    if far == 0 { 0 } else { (far >> 19) << 16 | far & 0xffff }
}

/// The 16:16 address of a flat one below 512 MB.
pub fn far(p: u32) -> u32 {
    if p == 0 { 0 } else { ((p >> 16) << 3 | 7) << 16 | p & 0xffff }
}
