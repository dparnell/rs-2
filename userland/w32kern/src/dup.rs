//! DuplicateHandle into another process.
//!
//! A process's handles are indexes into its own table (handles.rs), so a
//! handle made for another process is written to a table in named shared
//! memory (`\SHAREMEM\W32\DUPS`, under `\SEM32\W32\DUPS`): the process it
//! is for, its value (from a counter, `BASE` up, so it is no other handle
//! there), and what it is. That process takes it into its own table the
//! first time it uses the value. Process handles only: Firebird's server
//! gives each local client a handle to itself so, which the client waits
//! on to see the server end.

use crate::handles::Obj;
use crate::sync::{Kind, Waitable};

/// The first value given to handles made for another process.
pub const BASE: u32 = 0x0040_0000;
const SLOTS: usize = 256;
const PROCESS: u32 = 1;

#[repr(C)]
struct Entry {
    /// The process it is for (0: free).
    target: u32,
    value: u32,
    kind: u32,
    arg: u32,
}

#[repr(C)]
struct Table {
    next: u32,
    _pad: [u32; 3],
    e: [Entry; SLOTS],
}

static MAP: crate::Global<(u32, u32)> = crate::Global::new((0, 0));

unsafe extern "C" {
    #[link_name = "DOSCALLS.332"]
    fn DosOpenMutexSem(name: *const u8, phmtx: *mut u32) -> u32;
}

fn locked<R>(f: impl FnOnce(&mut Table) -> R) -> Option<R> {
    let (mut t, mut m) = MAP.with(|x| *x);
    if t == 0 {
        let name = b"\\SEM32\\W32\\DUPS\0";
        let rc = unsafe { os2::DosCreateMutexSem(name.as_ptr(), &mut m, 0, 0) };
        // ERROR_DUPLICATE_NAME: another process made it.
        if rc == 285 {
            if unsafe { DosOpenMutexSem(name.as_ptr(), &mut m) } != 0 {
                return None;
            }
        } else if rc != 0 {
            return None;
        }
        let mem = b"\\SHAREMEM\\W32\\DUPS\0";
        let mut p: *mut u8 = core::ptr::null_mut();
        let size = core::mem::size_of::<Table>() as u32;
        // PAG_READ | PAG_WRITE | PAG_COMMIT, zeroed; ERROR_ALREADY_EXISTS.
        let rc = unsafe { os2::DosAllocSharedMem(&mut p, mem.as_ptr(), size, 0x13) };
        if rc == 183 {
            if unsafe { os2::DosGetNamedSharedMem(&mut p, mem.as_ptr(), 3) } != 0 {
                return None;
            }
        } else if rc != 0 {
            return None;
        }
        t = p as u32;
        MAP.with(|x| *x = (t, m));
    }
    unsafe { os2::DosRequestMutexSem(m, 0xffff_ffff) };
    let r = f(unsafe { &mut *(t as *mut Table) });
    unsafe { os2::DosReleaseMutexSem(m) };
    Some(r)
}

/// Make a handle to `o` for process `target`: its value there.
pub fn give(o: &Obj, target: u32) -> Option<u32> {
    let (kind, arg) = match o {
        Obj::Wait(w) => match w.read(|k| if let Kind::Process { pid, .. } = k { Some(*pid) } else { None }) {
            // 0: this process (GetCurrentProcess).
            Some(pid) => (PROCESS, if pid == 0 { crate::shared::pid() } else { pid }),
            None => return None,
        },
        _ => return None,
    };
    locked(|t| {
        // A slot that is free, or whose process ended without taking it.
        let i = t.e.iter().position(|e| e.target == 0).or_else(|| {
            let i = t.e.iter().position(|e| !crate::shared::alive(e.target))?;
            t.e[i].target = 0;
            Some(i)
        })?;
        let value = BASE + (t.next % 0x0100_0000) * 4;
        t.next = t.next.wrapping_add(1);
        t.e[i] = Entry { target, value, kind, arg };
        Some(value)
    })
    .flatten()
}

/// A handle made for this process, taken from the table (once).
pub fn take(h: u32) -> Option<Obj> {
    if h < BASE {
        return None;
    }
    let me = crate::shared::pid();
    let (kind, arg) = locked(|t| {
        let e = t.e.iter_mut().find(|e| e.target == me && e.value == h)?;
        e.target = 0;
        Some((e.kind, e.arg))
    })
    .flatten()?;
    match kind {
        PROCESS => Some(Obj::Wait(Waitable::new(Kind::Process { pid: arg, done: false, code: crate::sync::STILL_ACTIVE }))),
        _ => None,
    }
}
