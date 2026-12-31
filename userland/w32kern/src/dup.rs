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
//! Processes, threads of debuggees, events, mutexes and semaphores, files
//! and pipes (the kernel duplicates their handles: Rs2DupFileHandle), and
//! mappings of files and of shared memory, which is at one address in all
//! processes: Chromium's processes hand each other all of these. Whoever
//! duplicates another process's handle may ask for it to be closed there;
//! that process does so when it next makes a handle (`close_asked`).
//!
//! Events, mutexes and semaphores have their state in their process: one that gets shared is
//! made a nameless object of the table named ones are in (shared.rs),
//! which its process sees in its place.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::{ManuallyDrop, MaybeUninit};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::handles::{Obj, CURRENT_PROCESS};
use crate::mapping::Mapping;
use crate::shared;
use crate::sync::{Kind, Waitable};

/// The first value given to handles made for another process.
pub const BASE: u32 = 0x0040_0000;
const SLOTS: usize = 1024;
const PROCESS: u32 = 1;
/// A slot of the shared objects' table, held for the target.
pub const SYNC: u32 = 2;
/// Shared memory at `arg`, `more` bytes; the same for reading only.
const MEMORY: u32 = 3;
const MEMORY_READ: u32 = 4;
/// A mapping of file handle `arg` of the target; for reading only.
const FILEMAP: u32 = 5;
const FILEMAP_READ: u32 = 6;
/// The target's file handle `arg`; `more`: 1 overlapped, 2 append only.
const FILE: u32 = 7;
/// Not a handle for the target: it is to close its handle `value`.
const CLOSE: u32 = 8;

#[repr(C)]
struct Entry {
    /// The process it is for (0: free).
    target: u32,
    value: u32,
    kind: u32,
    arg: u32,
    more: u32,
}

#[repr(C)]
struct Table {
    next: u32,
    /// How many CLOSE entries there are.
    closes: u32,
    _pad: [u32; 2],
    e: [Entry; SLOTS],
}

static MAP: crate::Global<(u32, u32)> = crate::Global::new((0, 0));

unsafe extern "C" {
    #[link_name = "DOSCALLS.332"]
    fn DosOpenMutexSem(name: *const u8, phmtx: *mut u32) -> u32;
    #[link_name = "DOSCALLS.303"]
    fn DosGiveSharedMem(pb: u32, pid: u32, flag: u32) -> u32;
    #[link_name = "RS2API.737"]
    fn Rs2DupFileHandle(from: u32, hf: u32, to: u32, new: *mut u32) -> u32;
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

/// What a mapping is to another process that has its file handle by the
/// same number: a kind, its argument and size.
pub fn mapping(m: &Mapping) -> Option<(u32, u32, u32)> {
    let ro = m.read_only as u32;
    m.memory().map(|(a, n)| (MEMORY + ro, a, n)).or(m.of_file().map(|(hf, n)| (FILEMAP + ro, hf, n)))
}

/// What another process needs to make its own object of `o`: PROCESS and
/// its ID, or SYNC and its slot of the shared objects' table; a file handle
/// (of this process still) or mapping.
pub fn portable(o: &Obj) -> Option<(u32, u32, u32)> {
    let w = match o {
        Obj::Wait(w) => w,
        Obj::Mapping(m) => return mapping(m),
        Obj::File { hf } => return Some((FILE, *hf, crate::overlapped::is(*hf) as u32 | (crate::file::is_append_only(*hf) as u32) << 1)),
        _ => return None,
    };
    match w.read(|k| if let Kind::Process { pid, .. } = k { Some(*pid) } else { None }) {
        // 0: this process (GetCurrentProcess).
        Some(pid) => Some((PROCESS, if pid == 0 { shared::pid() } else { pid }, 0)),
        None => {
            let slot = w.update(|k| share(k, shared::pid()).inspect(|&s| *k = Kind::Shared(shared::held(s))).or(slot_of(k)))?;
            Some((SYNC, slot as u32, 0))
        }
    }
}

/// The object `portable` told of, in this process.
pub fn object(kind: u32, arg: u32, more: u32) -> Option<Obj> {
    Some(match kind {
        PROCESS => Obj::Wait(Waitable::new(Kind::Process { pid: arg, done: false, code: crate::sync::STILL_ACTIVE })),
        SYNC => Obj::Wait(Waitable::new(Kind::Shared(shared::held(arg as usize)))),
        MEMORY | MEMORY_READ => Obj::Mapping(Arc::new(crate::mapping::inherited(arg, more, kind == MEMORY_READ)?)),
        FILEMAP | FILEMAP_READ => Obj::Mapping(Arc::new(crate::mapping::of_handle(arg, more, kind == FILEMAP_READ))),
        FILE => {
            if more & 1 != 0 {
                crate::overlapped::register(arg);
            }
            if more & 2 != 0 {
                crate::file::append_only(arg);
            }
            Obj::File { hf: arg }
        }
        _ => return None,
    })
}

/// A process's file handle in another (0: this one).
fn dup_file(from: u32, hf: u32, to: u32) -> Option<u32> {
    let mut new = 0;
    (unsafe { Rs2DupFileHandle(from, hf, to, &mut new) } == 0).then_some(new)
}

/// Make a handle to `o` for process `target`: its value there.
pub fn give(o: &Obj, target: u32) -> Option<u32> {
    let (kind, mut arg, more) = portable(o)?;
    match kind {
        SYNC if !shared::hold(arg as usize, target) => return None,
        FILE | FILEMAP | FILEMAP_READ => arg = dup_file(0, arg, target)?,
        _ => {}
    }
    locked(|t| {
        let i = free(t)?;
        // The target has the memory from now on, whatever becomes of ours
        // before it uses the handle. (Under the table's lock: it does not
        // let the memory go before it sees the entry.)
        if matches!(kind, MEMORY | MEMORY_READ) && unsafe { DosGiveSharedMem(arg, target, 3) } != 0 {
            return None;
        }
        let value = BASE + (t.next % 0x0100_0000) * 4;
        t.next = t.next.wrapping_add(1);
        t.e[i] = Entry { target, value, kind, arg, more };
        Some(value)
    })
    .flatten()
}

/// A slot that is free, or whose process ended without taking it.
fn free(t: &mut Table) -> Option<usize> {
    t.e.iter().position(|e| e.target == 0).or_else(|| {
        let i = t.e.iter().position(|e| !crate::shared::alive(e.target))?;
        if t.e[i].kind == CLOSE {
            t.closes -= 1;
        }
        t.e[i].target = 0;
        Some(i)
    })
}

/// A handle made for process `pid`, taken from the table (once): what
/// `then` makes of it before the entry goes.
fn taken<R>(pid: u32, h: u32, then: impl FnOnce(u32, u32, u32) -> R) -> Option<R> {
    if h < BASE {
        return None;
    }
    locked(|t| {
        let e = t.e.iter_mut().find(|e| e.target == pid && e.value == h && e.kind != CLOSE)?;
        let r = then(e.kind, e.arg, e.more);
        e.target = 0;
        Some(r)
    })
    .flatten()
}

/// For `taken`: memory is counted while its entry is still there
/// (`let_go_memory`); other objects are made outside the lock.
fn memory(kind: u32, arg: u32, more: u32) -> Result<Option<Obj>, (u32, u32, u32)> {
    if matches!(kind, MEMORY | MEMORY_READ) { Ok(object(kind, arg, more)) } else { Err((kind, arg, more)) }
}

/// A handle made for this process.
pub fn take(h: u32) -> Option<Obj> {
    match taken(shared::pid(), h, memory)? {
        Ok(o) => o,
        Err((kind, arg, more)) => object(kind, arg, more),
    }
}

/// A mapping of the shared memory at `a` goes; the memory with the last
/// one, but not when a handle to it waits for this process.
pub fn let_go_memory(a: u32) {
    if MAP.with(|x| x.0) == 0 && !crate::handles::has_family() {
        return crate::mapping::let_go(a, false);
    }
    let me = shared::pid();
    let done = locked(|t| {
        let waits = t.e.iter().any(|e| e.target == me && matches!(e.kind, MEMORY | MEMORY_READ) && e.arg == a);
        crate::mapping::let_go(a, waits);
    });
    if done.is_none() {
        crate::mapping::let_go(a, false);
    }
}

/// Process `pid` is to close its handle `h` (DUPLICATE_CLOSE_SOURCE).
pub fn ask_close(pid: u32, h: u32) {
    // (One it has not taken yet is only an entry here.)
    if taken(pid, h, |_, _, _| ()).is_some() {
        return;
    }
    locked(|t| {
        if let Some(i) = free(t) {
            t.e[i] = Entry { target: pid, value: h, kind: CLOSE, arg: 0, more: 0 };
            t.closes += 1;
        }
    });
}

/// Close the handles others asked this process to.
pub fn close_asked() {
    static FAMILY: AtomicBool = AtomicBool::new(false);
    let t = MAP.with(|x| x.0);
    if t == 0 {
        // Only a process that others gave handles is asked.
        if !crate::handles::has_family() || FAMILY.swap(true, Relaxed) {
            return;
        }
        locked(|_| ());
        return;
    }
    if unsafe { (&raw const (*(t as *const Table)).closes).read_volatile() } == 0 {
        return;
    }
    let me = shared::pid();
    while let Some(h) = locked(|t| {
        let e = t.e.iter_mut().find(|e| e.target == me && e.kind == CLOSE)?;
        e.target = 0;
        let h = e.value;
        t.closes -= 1;
        Some(h)
    })
    .flatten()
    {
        crate::handles::CloseHandle(h);
    }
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
    let table = |w: usize| peek::<[usize; 3]>(pid, w).map(|v| *v);
    let mut o = None;
    // The other process may be putting a new handle into its table: read it
    // until nothing moved meanwhile.
    for _ in 0..20 {
        let w = if h >= BASE { crate::handles::GIVEN.addr() } else { crate::handles::TABLE.addr() };
        let before = table(w);
        o = if h >= BASE {
            let v = peek::<Vec<(u32, Obj)>>(pid, w)?;
            (0..v.len()).find_map(|i| peek::<(u32, Obj)>(pid, unsafe { v.as_ptr().add(i) } as usize).filter(|e| e.0 == h)).map(|e| ManuallyDrop::new(ManuallyDrop::into_inner(e).1))
        } else {
            let v = peek::<Vec<Option<Obj>>>(pid, w)?;
            let i = (h / 4 - 1) as usize;
            (i < v.len()).then(|| peek::<Option<Obj>>(pid, unsafe { v.as_ptr().add(i) } as usize)).flatten().and_then(|e| ManuallyDrop::into_inner(e).map(ManuallyDrop::new))
        };
        if table(w) == before && o.is_some() {
            break;
        }
        if h >= BASE && o.is_none() {
            // One it was given and has not used.
            if let Some(r) = taken(pid, h, memory) {
                let (kind, arg, more) = match r {
                    Ok(o) => return o,
                    Err(x) => x,
                };
                let arg = if matches!(kind, FILE | FILEMAP | FILEMAP_READ) { dup_file(pid, arg, 0)? } else { arg };
                if kind == SYNC && !shared::hold(arg as usize, shared::pid()) {
                    return None;
                }
                return object(kind, arg, more);
            }
        }
    }
    let o = o?;
    let w = match &*o {
        Obj::Wait(w) => w,
        Obj::File { hf } => {
            let has = |list: usize| peek::<Vec<u32>>(pid, list).is_some_and(|v| (0..v.len()).any(|i| peek::<u32>(pid, unsafe { v.as_ptr().add(i) } as usize).is_some_and(|x| *x == *hf)));
            let more = has(crate::overlapped::PIPES.addr()) as u32;
            return object(FILE, dup_file(pid, *hf, 0)?, more);
        }
        Obj::Mapping(m) => {
            let m = peek::<Mapping>(pid, Arc::as_ptr(m) as usize)?;
            let (kind, arg, more) = mapping(&m)?;
            let arg = if kind >= FILEMAP { dup_file(pid, arg, 0)? } else { arg };
            return object(kind, arg, more);
        }
        _ => return None,
    };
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
