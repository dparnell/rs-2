//! Named events, mutexes and semaphores, shared by every process that
//! opens the name (docs/WIN32.md, "Named objects").
//!
//! Their state is a table in named shared memory (`\SHAREMEM\W32\SYNC`)
//! under a named OS/2 mutex (`\SEM32\W32\SYNC`). Each slot has a named
//! OS/2 event semaphore (`\SEM32\W32\SYNC<slot>`) that whoever changes the
//! object posts; a waiter checks the state under the mutex, resets the
//! semaphores of what it waits for (still under it, so no change is
//! lost) and waits on them (sync.rs, a MuxWait with its own semaphore).
//! A slot counts the handles each process has open; a process that
//! ended without closing them is found when the name is next looked up,
//! as is a mutex's owner that ended (the mutex is abandoned).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::{err, fail, Global};

const SLOTS: usize = 256;
const NAME: usize = 160;
const OPENERS: usize = 16;

pub const EVENT: u32 = 1;
pub const MUTEX: u32 = 2;
pub const SEMAPHORE: u32 = 3;

/// A slot of the table (256 bytes).
#[repr(C)]
pub struct Entry {
    /// 0 free, else the kind.
    pub kind: u32,
    pub manual: u32,
    /// An event's signalled state, a semaphore's count.
    pub state: i32,
    pub max: i32,
    /// A mutex's owner (process, thread) and recursion count; set when
    /// its owner ended without releasing it.
    pub owner_pid: u32,
    pub owner_tid: u32,
    pub count: u32,
    pub abandoned: u32,
    /// The processes with handles to it, and how many each.
    pub openers: [(u16, u16); OPENERS],
    pub name: [u8; NAME],
}

const _: () = assert!(core::mem::size_of::<Entry>() == 256);

unsafe extern "C" {
    #[link_name = "DOSCALLS.325"]
    fn DosOpenEventSem(name: *const u8, phev: *mut u32) -> u32;
    #[link_name = "DOSCALLS.332"]
    fn DosOpenMutexSem(name: *const u8, phmtx: *mut u32) -> u32;
    #[link_name = "DOSCALLS.368"]
    fn DosQuerySysState(list: u32, level: u32, pid: u32, tid: u32, buf: *mut u8, cb: u32) -> u32;
}

const ERROR_DUPLICATE_NAME: u32 = 285;
const ERROR_ALREADY_EXISTS: u32 = 183;
const DC_SEM_SHARED: u32 = 1;

/// The table and its mutex, in this process.
static TABLE: Global<(u32, u32)> = Global::new((0, 0));

fn table() -> Option<(*mut Entry, u32)> {
    let (t, m) = TABLE.with(|x| *x);
    if t != 0 {
        return Some((t as *mut Entry, m));
    }
    let mut mtx = 0u32;
    let name = b"\\SEM32\\W32\\SYNC\0";
    let rc = unsafe { os2::DosCreateMutexSem(name.as_ptr(), &mut mtx, 0, 0) };
    if rc == ERROR_DUPLICATE_NAME {
        if unsafe { DosOpenMutexSem(name.as_ptr(), &mut mtx) } != 0 {
            return None;
        }
    } else if rc != 0 {
        return None;
    }
    let mem = b"\\SHAREMEM\\W32\\SYNC\0";
    let mut p: *mut u8 = core::ptr::null_mut();
    // PAG_READ | PAG_WRITE | PAG_COMMIT: zeroed, every slot free.
    let rc = unsafe { os2::DosAllocSharedMem(&mut p, mem.as_ptr(), (SLOTS * 256) as u32, 0x13) };
    if rc == ERROR_ALREADY_EXISTS {
        // PAG_READ | PAG_WRITE
        if unsafe { os2::DosGetNamedSharedMem(&mut p, mem.as_ptr(), 3) } != 0 {
            return None;
        }
    } else if rc != 0 {
        return None;
    }
    TABLE.with(|x| *x = (p as u32, mtx));
    Some((p as *mut Entry, mtx))
}

/// Run `f` on the table under its mutex.
pub fn locked<R>(f: impl FnOnce(&mut [Entry]) -> R) -> Option<R> {
    let (t, m) = table()?;
    crate::busy(1);
    unsafe { os2::DosRequestMutexSem(m, 0xffff_ffff) };
    let r = f(unsafe { core::slice::from_raw_parts_mut(t, SLOTS) });
    unsafe { os2::DosReleaseMutexSem(m) };
    crate::busy(-1);
    Some(r)
}

pub fn pid() -> u32 {
    crate::teb_get(crate::TEB_PID)
}

/// Does process `pid` still run?
pub fn alive(pid: u32) -> bool {
    let mut b = alloc::vec![0u8; 16 * 1024];
    // QS_PROCESS for that process: no record if it is gone.
    if unsafe { DosQuerySysState(1, 0, pid, 0, b.as_mut_ptr(), b.len() as u32) } != 0 {
        return true;
    }
    let base = b.as_ptr() as usize;
    let p = unsafe { ((base + 4) as *const u32).read_unaligned() } as usize;
    p >= base && p + 4 <= base + b.len() && unsafe { (p as *const u32).read_unaligned() } == 1
}

/// The slot's change semaphore, open in this process (one handle per
/// object handle).
fn change_sem(slot: usize) -> u32 {
    let name = alloc::format!("\\SEM32\\W32\\SYNC{slot}\0");
    let mut h = 0u32;
    let rc = unsafe { os2::DosCreateEventSem(name.as_ptr(), &mut h, DC_SEM_SHARED, 0) };
    if rc == ERROR_DUPLICATE_NAME {
        unsafe { DosOpenEventSem(name.as_ptr(), &mut h) };
    }
    h
}

/// Windows' "Global\" and "Local\" prefixes name the one namespace here.
fn key(name: &[u8]) -> Vec<u8> {
    let up = name.to_ascii_uppercase();
    let s = up.strip_prefix(b"GLOBAL\\").or_else(|| up.strip_prefix(b"LOCAL\\")).unwrap_or(&up);
    s[..s.len().min(NAME - 1)].to_vec()
}

fn name_of(e: &Entry) -> &[u8] {
    let n = e.name.iter().position(|&c| c == 0).unwrap_or(NAME);
    &e.name[..n]
}

/// Forget the handles of processes that ended; a slot nobody has open is
/// free. A mutex whose owner ended is abandoned.
fn prune(e: &mut Entry) {
    for o in e.openers.iter_mut() {
        if o.0 != 0 && !alive(o.0 as u32) {
            *o = (0, 0);
        }
    }
    if e.openers.iter().all(|o| o.0 == 0) {
        e.kind = 0;
        return;
    }
    if e.kind == MUTEX && e.owner_pid != 0 && !e.openers.iter().any(|o| o.0 as u32 == e.owner_pid) && !alive(e.owner_pid) {
        abandon(e);
    }
}

pub fn abandon(e: &mut Entry) {
    e.owner_pid = 0;
    e.owner_tid = 0;
    e.count = 0;
    e.abandoned = 1;
}

fn add_opener(e: &mut Entry, me: u32) -> bool {
    if let Some(o) = e.openers.iter_mut().find(|o| o.0 as u32 == me) {
        o.1 += 1;
        return true;
    }
    match e.openers.iter_mut().find(|o| o.0 == 0) {
        Some(o) => {
            *o = (me as u16, 1);
            true
        }
        None => false,
    }
}

/// A handle's hold on a slot: its change semaphore, and its count in the
/// slot, given back when the last reference goes (CloseHandle).
pub struct Shared {
    pub slot: usize,
    /// 0 until it is first used.
    sem: AtomicU32,
}

impl Shared {
    pub fn sem(&self) -> u32 {
        let s = self.sem.load(Ordering::Acquire);
        if s != 0 {
            return s;
        }
        let new = change_sem(self.slot);
        match self.sem.compare_exchange(0, new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => new,
            Err(s) => {
                unsafe { os2::DosCloseEventSem(new) };
                s
            }
        }
    }

    /// Rs2W32HandleType's number for it: 3 event, 4 mutex, 5 semaphore.
    pub fn type_number(&self) -> u32 {
        locked(|t| t[self.slot].kind).unwrap_or(EVENT) + 2
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let me = pid();
        locked(|t| {
            let e = &mut t[self.slot];
            if let Some(o) = e.openers.iter_mut().find(|o| o.0 as u32 == me) {
                o.1 = o.1.saturating_sub(1);
                if o.1 == 0 {
                    *o = (0, 0);
                }
            }
            if e.openers.iter().all(|o| o.0 == 0) {
                e.kind = 0;
            }
        });
        let s = *self.sem.get_mut();
        if s != 0 {
            unsafe { os2::DosCloseEventSem(s) };
        }
    }
}

/// Create (`init` Some: the new object's state) or open the named object
/// of `kind`: the handle's hold, and whether it existed. Fails with
/// ERROR_INVALID_HANDLE for a name another kind of object has, as Windows
/// does, and ERROR_FILE_NOT_FOUND opening a name nobody has.
pub fn open(name: &[u8], kind: u32, init: Option<impl FnOnce(&mut Entry)>) -> Result<(Shared, bool), u32> {
    let k = key(name);
    let me = pid();
    let r = locked(|t| {
        let mut found = None;
        for (i, e) in t.iter_mut().enumerate() {
            if e.kind != 0 && name_of(e) == &k[..] {
                prune(e);
                if e.kind != 0 {
                    found = Some(i);
                }
                break;
            }
        }
        if let Some(i) = found {
            if t[i].kind != kind {
                return Err(err::INVALID_HANDLE);
            }
            if !add_opener(&mut t[i], me) {
                return Err(err::NOT_ENOUGH_MEMORY);
            }
            return Ok((i, true));
        }
        let Some(init) = init else { return Err(err::FILE_NOT_FOUND) };
        // A free slot, else one whose processes all ended.
        let i = match t.iter().position(|e| e.kind == 0) {
            Some(i) => i,
            None => {
                let i = (0..SLOTS).find(|&i| {
                    prune(&mut t[i]);
                    t[i].kind == 0
                });
                i.ok_or(err::NOT_ENOUGH_MEMORY)?
            }
        };
        let e = &mut t[i];
        *e = unsafe { core::mem::zeroed() };
        e.kind = kind;
        e.name[..k.len()].copy_from_slice(&k);
        init(e);
        add_opener(e, me);
        Ok((i, false))
    })
    .ok_or(err::NOT_ENOUGH_MEMORY)?;
    let (slot, existed) = r?;
    Ok((Shared { slot, sem: AtomicU32::new(change_sem(slot)) }, existed))
}

/// A slot for an object without a name that gets shared (dup.rs), opened
/// by process `owner`.
pub fn anonymous(kind: u32, owner: u32, init: impl FnOnce(&mut Entry)) -> Option<usize> {
    locked(|t| {
        let i = (0..SLOTS).find(|&i| t[i].kind == 0).or_else(|| {
            (0..SLOTS).find(|&i| {
                prune(&mut t[i]);
                t[i].kind == 0
            })
        })?;
        let e = &mut t[i];
        *e = unsafe { core::mem::zeroed() };
        e.kind = kind;
        // (A name nobody can ask for.)
        let name = alloc::format!("\x01{i}");
        e.name[..name.len()].copy_from_slice(name.as_bytes());
        init(e);
        add_opener(e, owner);
        Some(i)
    })
    .flatten()
}

/// One more handle to a slot, for process `who`.
pub fn hold(slot: usize, who: u32) -> bool {
    slot < SLOTS && locked(|t| t[slot].kind != 0 && add_opener(&mut t[slot], who)).unwrap_or(false)
}

/// This process's hold on a slot that counts it already.
pub fn held(slot: usize) -> Shared {
    Shared { slot, sem: AtomicU32::new(0) }
}

/// Change a slot under the table's mutex and post its waiters.
pub fn update<R>(s: &Shared, f: impl FnOnce(&mut Entry) -> R) -> R {
    let r = locked(|t| f(&mut t[s.slot])).unwrap_or_else(|| unreachable!());
    unsafe { os2::DosPostEventSem(s.sem()) };
    r
}

/// Create a named object or open the one there is: the handle, with
/// GetLastError ERROR_ALREADY_EXISTS for one that was there.
pub fn create(name: &[u8], kind: u32, init: impl FnOnce(&mut Entry)) -> u32 {
    match open(name, kind, Some(init)) {
        Ok((s, existed)) => {
            let h = crate::handles::add(crate::handles::Obj::Wait(crate::sync::Waitable::new(crate::sync::Kind::Shared(s))));
            crate::set_error(if existed { err::ALREADY_EXISTS } else { 0 });
            h
        }
        Err(e) => fail(e, 0),
    }
}

/// OpenEvent, OpenMutex, OpenSemaphore.
pub fn open_existing(name: &[u8], kind: u32) -> u32 {
    match open(name, kind, None::<fn(&mut Entry)>) {
        Ok((s, _)) => crate::handles::add(crate::handles::Obj::Wait(crate::sync::Waitable::new(crate::sync::Kind::Shared(s)))),
        Err(e) => fail(e, 0),
    }
}
