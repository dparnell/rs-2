//! DuplicateHandle into another process.
//!
//! A process's handles are indexes into its own table (handles.rs), so a
//! handle made for another process is written to a table in named shared
//! memory (`\SHAREMEM\W32\DUPS`, under `\SEM32\W32\DUPS`): the process it
//! is for, its value (from a counter, `BASE` up, so it is no other handle
//! there), and what it is. That process takes it into its own table the
//! first time it uses the value. Firebird's server gives each local client
//! a handle to itself so, which the client waits on to see the server end.
//!
//! And out of another process (`from_other`), which .NET's debugger does
//! with the events of the CLR it debugs, while that is stopped: W32KERN is
//! at the same address in every process, so the other's table is read
//! where this one's is.
//!
//! Processes, threads of debuggees, events, mutexes and semaphores. The
//! last three have their state in their process: one that gets shared is
//! made a nameless object of the table named ones are in (shared.rs),
//! which its process sees in its place.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::{ManuallyDrop, MaybeUninit};

use crate::handles::{Obj, CURRENT_PROCESS};
use crate::shared;
use crate::sync::{Kind, Waitable};

/// The first value given to handles made for another process.
pub const BASE: u32 = 0x0040_0000;
const SLOTS: usize = 256;
const PROCESS: u32 = 1;
/// A slot of the shared objects' table, held for the target.
pub const SYNC: u32 = 2;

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

/// What another process needs to make its own object of `o`: PROCESS and
/// its ID, or SYNC and its slot of the shared objects' table.
pub fn portable(o: &Obj) -> Option<(u32, u32)> {
    let Obj::Wait(w) = o else { return None };
    match w.read(|k| if let Kind::Process { pid, .. } = k { Some(*pid) } else { None }) {
        // 0: this process (GetCurrentProcess).
        Some(pid) => Some((PROCESS, if pid == 0 { shared::pid() } else { pid })),
        None => {
            let slot = w.update(|k| share(k, shared::pid()).inspect(|&s| *k = Kind::Shared(shared::held(s))).or(slot_of(k)))?;
            Some((SYNC, slot as u32))
        }
    }
}

/// The object `portable` told of, in this process.
pub fn object(kind: u32, arg: u32) -> Option<Obj> {
    match kind {
        PROCESS => Some(Obj::Wait(Waitable::new(Kind::Process { pid: arg, done: false, code: crate::sync::STILL_ACTIVE }))),
        SYNC => Some(Obj::Wait(Waitable::new(Kind::Shared(shared::held(arg as usize))))),
        _ => None,
    }
}

/// Make a handle to `o` for process `target`: its value there.
pub fn give(o: &Obj, target: u32) -> Option<u32> {
    let (kind, arg) = portable(o)?;
    if kind == SYNC && !shared::hold(arg as usize, target) {
        return None;
    }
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
    object(kind, arg)
}

fn slot_of(k: &Kind) -> Option<usize> {
    if let Kind::Shared(s) = k { Some(s.slot) } else { None }
}

/// A slot of the shared table with the state of process `owner`'s event,
/// mutex or semaphore; None for other objects (and shared ones).
fn share(k: &Kind, owner: u32) -> Option<usize> {
    match *k {
        Kind::Event { manual, signaled } => shared::anonymous(shared::EVENT, owner, |e| {
            e.manual = manual as u32;
            e.state = signaled as i32;
        }),
        Kind::Semaphore { count, max } => shared::anonymous(shared::SEMAPHORE, owner, |e| {
            e.state = count;
            e.max = max;
        }),
        Kind::Mutex { owner: tid, count } => shared::anonymous(shared::MUTEX, owner, |e| {
            if tid != 0 {
                (e.owner_pid, e.owner_tid, e.count) = (owner, tid, count);
            }
        }),
        _ => None,
    }
}

// ---- Out of another process ----

unsafe extern "C" {
    #[link_name = "RS2API.436"]
    fn Rs2W32ProcessMemory(pid: u32, addr: usize, buf: usize, cb: u32, write: u32, done: *mut u32) -> u32;
    #[link_name = "RS2API.447"]
    fn Rs2W32PostSem(pid: u32, hev: u32) -> u32;
}

/// A value in process `pid`'s memory, to look at only.
fn peek<T>(pid: u32, addr: usize) -> Option<ManuallyDrop<T>> {
    let mut v = MaybeUninit::<T>::uninit();
    let mut n = 0;
    let size = core::mem::size_of::<T>() as u32;
    (unsafe { Rs2W32ProcessMemory(pid, addr, v.as_mut_ptr() as usize, size, 0, &mut n) } == 0).then(|| ManuallyDrop::new(unsafe { v.assume_init() }))
}

/// What process `pid`'s handle `h` is, as an object of this process.
pub fn from_other(pid: u32, h: u32) -> Option<Obj> {
    let process = |pid| Some(Obj::Wait(Waitable::new(Kind::Process { pid, done: false, code: crate::sync::STILL_ACTIVE })));
    if h == CURRENT_PROCESS {
        return process(pid);
    }
    if h == 0 || h % 4 != 0 {
        return None;
    }
    let o: ManuallyDrop<Obj> = if h >= BASE {
        let v = peek::<Vec<(u32, Obj)>>(pid, crate::handles::GIVEN.addr())?;
        (0..v.len()).find_map(|i| peek::<(u32, Obj)>(pid, unsafe { v.as_ptr().add(i) } as usize).filter(|e| e.0 == h)).map(|e| ManuallyDrop::new(ManuallyDrop::into_inner(e).1))?
    } else {
        let v = peek::<Vec<Option<Obj>>>(pid, crate::handles::TABLE.addr())?;
        let i = (h / 4 - 1) as usize;
        if i >= v.len() {
            return None;
        }
        ManuallyDrop::new(ManuallyDrop::into_inner(peek::<Option<Obj>>(pid, unsafe { v.as_ptr().add(i) } as usize)?)?)
    };
    let Obj::Wait(w) = &*o else { return None };
    let at = Arc::as_ptr(w) as usize;
    // Not while one of its threads changes an object.
    for _ in 0..100 {
        if peek::<u8>(pid, crate::sync::SYNC.addr()).is_some_and(|b| *b == 0) {
            break;
        }
        unsafe { os2::DosSleep(1) };
    }
    let w = peek::<Waitable>(pid, at)?;
    let k = unsafe { &*w.kind.get() };
    let slot = match k {
        Kind::Process { pid: p, .. } => return process(if *p == 0 { pid } else { *p }),
        Kind::Thread { tid, .. } => return crate::debug::thread_object(pid, *tid).map(Obj::Wait),
        Kind::Shared(s) => s.slot,
        _ => {
            let slot = share(k, pid)?;
            let new = ManuallyDrop::new(Kind::Shared(shared::held(slot)));
            let mut n = 0;
            // (The offset of `kind`, an UnsafeCell, in the Waitable.)
            let field = at + core::mem::offset_of!(Waitable, kind);
            let size = core::mem::size_of::<Kind>() as u32;
            if unsafe { Rs2W32ProcessMemory(pid, field, &new as *const _ as usize, size, 1, &mut n) } != 0 {
                return None;
            }
            // Its waiters look again.
            let v = unsafe { &*w.waiters.get() };
            for i in 0..v.len() {
                if let Some(ev) = peek::<u32>(pid, unsafe { v.as_ptr().add(i) } as usize) {
                    unsafe { Rs2W32PostSem(pid, *ev) };
                }
            }
            slot
        }
    };
    shared::hold(slot, shared::pid()).then(|| Obj::Wait(Waitable::new(Kind::Shared(shared::held(slot)))))
}
