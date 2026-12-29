//! What KERNEL32 has had since Windows 7 and 8, as Visual C++'s current
//! runtime, Java 25 and Rust programs use it: waiting on an address, the
//! thread pool of Vista (`TP_WORK`, timers, waits), the `Ex` calls that
//! make objects, several completion packets at once, jobs' and processes'
//! information.


use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::handles;
use crate::sync::*;
use crate::text::to_wide;
use crate::{err, fail, set_error, Global, FALSE, TRUE};

const ERROR_TIMEOUT: u32 = 1460;

fn event() -> Arc<Waitable> {
    Waitable::new(Kind::Event { manual: false, signaled: false })
}

fn signal(e: &Waitable) {
    e.update(|k| {
        if let Kind::Event { signaled, .. } = k {
            *signaled = true;
        }
    });
}

// ---- WaitOnAddress ----
//
// Who waits is in a list, by address, each thread with an event of its
// own. A thread is in the list before it compares, and who wakes has
// changed the value before it looks at the list: no wakeup is lost.

static SLEEPERS: Global<VecDeque<(usize, Arc<Waitable>)>> = Global::new(VecDeque::new());

unsafe fn same(a: usize, b: usize, size: usize) -> bool {
    unsafe {
        match size {
            1 => (a as *const u8).read_volatile() == *(b as *const u8),
            2 => (a as *const u16).read_volatile() == *(b as *const u16),
            4 => (a as *const u32).read_volatile() == *(b as *const u32),
            _ => (a as *const u64).read_volatile() == *(b as *const u64),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitOnAddress(at: usize, compare: usize, size: usize, ms: u32) -> i32 {
    if !matches!(size, 1 | 2 | 4 | 8) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    if unsafe { !same(at, compare, size) } {
        return TRUE;
    }
    let ev = event();
    SLEEPERS.with(|s| s.push_back((at, ev.clone())));
    core::sync::atomic::fence(Ordering::SeqCst);
    let changed = unsafe { !same(at, compare, size) };
    let woken = !changed && wait(core::slice::from_ref(&ev), false, ms) == WAIT_OBJECT_0;
    if woken {
        return TRUE;
    }
    let listed = SLEEPERS.with(|s| match s.iter().position(|(_, e)| Arc::ptr_eq(e, &ev)) {
        Some(i) => s.remove(i).is_some(),
        None => false,
    });
    // (Not listed: woken since.)
    if changed || !listed { TRUE } else { fail(ERROR_TIMEOUT, FALSE) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WakeByAddressSingle(at: usize) {
    core::sync::atomic::fence(Ordering::SeqCst);
    let e = SLEEPERS.with(|s| s.iter().position(|(a, _)| *a == at).and_then(|i| s.remove(i)));
    if let Some((_, e)) = e {
        signal(&e);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WakeByAddressAll(at: usize) {
    core::sync::atomic::fence(Ordering::SeqCst);
    let mut woken = VecDeque::new();
    SLEEPERS.with(|s| {
        s.retain(|x| {
            if x.0 == at {
                woken.push_back(x.1.clone());
            }
            x.0 != at
        })
    });
    for e in woken {
        signal(&e);
    }
}

// ---- Objects made by the Ex calls ----

/// CREATE_EVENT_MANUAL_RESET 1, CREATE_EVENT_INITIAL_SET 2.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateEventExW(sa: usize, name: *const u16, flags: u32, _access: u32) -> usize {
    CreateEventW(sa, (flags & 1) as i32, (flags >> 1 & 1) as i32, name)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMutexExW(sa: usize, name: *const u16, flags: u32, _access: u32) -> usize {
    CreateMutexW(sa, (flags & 1) as i32, name)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateSemaphoreExW(sa: usize, initial: i32, max: i32, name: *const u16, _flags: u32, _access: u32) -> usize {
    CreateSemaphoreW(sa, initial, max, name)
}

// ---- The thread pool ----
//
// A TP_WORK, TP_TIMER or TP_WAIT is a Tp here; the pool and the timers
// are pool.rs's. A Tp lives until it is closed and its last callback is
// over.

#[derive(Clone, Copy, PartialEq)]
enum What {
    Work,
    Timer,
    Wait,
    /// TrySubmitThreadpoolCallback's: called once.
    Once,
}

pub struct Tp {
    what: What,
    func: usize,
    ctx: usize,
    /// Callbacks submitted and not over.
    busy: AtomicU32,
    /// Those of them not begun that are not to be made any more.
    cancelled: AtomicU32,
    /// The timer or registered wait that is set, 0 if none.
    set: AtomicUsize,
    result: AtomicU32,
}

fn tp(what: What, func: usize, ctx: usize) -> usize {
    let t = Tp { what, func, ctx, busy: AtomicU32::new(0), cancelled: AtomicU32::new(0), set: AtomicUsize::new(0), result: AtomicU32::new(0) };
    Arc::into_raw(Arc::new(t)) as usize
}

fn get(p: usize) -> &'static Tp {
    unsafe { &*(p as *const Tp) }
}

/// One more reference, for a callback under way.
fn hold(p: usize) {
    get(p).busy.fetch_add(1, Ordering::AcqRel);
    unsafe { Arc::increment_strong_count(p as *const Tp) };
}

fn drop_ref(p: usize) {
    unsafe { Arc::decrement_strong_count(p as *const Tp) };
}

fn run(p: usize) {
    let t = get(p);
    let skip = t.cancelled.try_update(Ordering::AcqRel, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok();
    if !skip {
        // (The instance, of which only the address is known, is the Tp.)
        match t.what {
            What::Once => crate::call(t.func, p, t.ctx, 0, 0),
            What::Work | What::Timer => crate::call(t.func, p, t.ctx, p, 0),
            What::Wait => crate::call(t.func, p, t.ctx, p, t.result.load(Ordering::Relaxed) as usize),
        };
    }
    if t.busy.fetch_sub(1, Ordering::AcqRel) == 1 {
        WakeByAddressAll(&t.busy as *const _ as usize);
    }
    drop_ref(p);
}

extern "stdcall" fn work_call(p: usize) -> u32 {
    run(p);
    0
}

extern "stdcall" fn timer_call(p: usize, fired: u32) {
    hold(p);
    get(p).result.store(!fired & 1, Ordering::Relaxed);
    run(p);
}

/// WaitForThreadpool*Callbacks(object, cancel those not begun).
fn wait_done(p: usize, cancel: i32) {
    if p == 0 {
        return;
    }
    let t = get(p);
    if cancel != 0 && t.what == What::Work {
        // (Those begun already are counted too; what is left over is
        // taken back below.)
        t.cancelled.store(t.busy.load(Ordering::Acquire), Ordering::Release);
    }
    loop {
        let n = t.busy.load(Ordering::Acquire);
        if n == 0 {
            break;
        }
        unsafe { WaitOnAddress(&t.busy as *const _ as usize, &n as *const _ as usize, 4, INFINITE) };
    }
    t.cancelled.store(0, Ordering::Release);
}

fn close(p: usize) {
    if p != 0 {
        unset(get(p));
        drop_ref(p);
    }
}

fn unset(t: &Tp) {
    let h = t.set.swap(0, Ordering::AcqRel);
    if h != 0 {
        match t.what {
            What::Timer => crate::pool::DeleteTimerQueueTimer(0, h as u32, 0),
            _ => crate::pool::UnregisterWait(h as u32),
        };
    }
}

/// A FILETIME as milliseconds from now: negative ones are relative.
unsafe fn due(ft: *const i64) -> u32 {
    let t = unsafe { ft.read_unaligned() };
    let d = if t <= 0 { -t } else { t - crate::time::now_ft() as i64 };
    (d.max(0) / 10_000).min(0xffff_fffe) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateThreadpoolWork(func: usize, ctx: usize, _env: usize) -> usize {
    tp(What::Work, func, ctx)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SubmitThreadpoolWork(p: usize) {
    hold(p);
    crate::pool::QueueUserWorkItem(work_call as *const () as usize, p, 0);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitForThreadpoolWorkCallbacks(p: usize, cancel: i32) {
    wait_done(p, cancel);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseThreadpoolWork(p: usize) {
    close(p);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TrySubmitThreadpoolCallback(func: usize, ctx: usize, _env: usize) -> i32 {
    let p = tp(What::Once, func, ctx);
    hold(p);
    drop_ref(p);
    crate::pool::QueueUserWorkItem(work_call as *const () as usize, p, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateThreadpoolTimer(func: usize, ctx: usize, _env: usize) -> usize {
    tp(What::Timer, func, ctx)
}

/// SetThreadpoolTimerEx: whether the timer was set before.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadpoolTimerEx(p: usize, at: *const i64, period: u32, _window: u32) -> i32 {
    let t = get(p);
    let was = t.set.load(Ordering::Acquire) != 0;
    unset(t);
    if !at.is_null() {
        let mut h = 0usize;
        unsafe {
            crate::pool::CreateTimerQueueTimer(&mut h, 0, timer_call as *const () as usize, p, due(at), period, 0);
        }
        t.set.store(h, Ordering::Release);
    }
    was as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadpoolTimer(p: usize, at: *const i64, period: u32, window: u32) {
    unsafe { SetThreadpoolTimerEx(p, at, period, window) };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsThreadpoolTimerSet(p: usize) -> i32 {
    (get(p).set.load(Ordering::Acquire) != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitForThreadpoolTimerCallbacks(p: usize, cancel: i32) {
    wait_done(p, cancel);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseThreadpoolTimer(p: usize) {
    close(p);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateThreadpoolWait(func: usize, ctx: usize, _env: usize) -> usize {
    tp(What::Wait, func, ctx)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadpoolWait(p: usize, object: u32, timeout: *const i64) {
    let t = get(p);
    unset(t);
    if object != 0 {
        let ms = if timeout.is_null() { INFINITE } else { unsafe { due(timeout) } };
        let mut h = 0usize;
        // (WT_EXECUTEONLYONCE)
        unsafe { crate::pool::RegisterWaitForSingleObject(&mut h, object, wait_call as *const () as usize, p, ms, 8) };
        t.set.store(h, Ordering::Release);
    }
}

extern "stdcall" fn wait_call(p: usize, timed_out: u32) {
    hold(p);
    get(p).result.store(if timed_out & 0xff != 0 { WAIT_TIMEOUT } else { WAIT_OBJECT_0 }, Ordering::Relaxed);
    run(p);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitForThreadpoolWaitCallbacks(p: usize, cancel: i32) {
    wait_done(p, cancel);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseThreadpoolWait(p: usize) {
    close(p);
}

/// (rs2 keeps a DLL that is freed, so there is nothing to put off.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeLibraryWhenCallbackReturns(_instance: usize, _module: usize) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CallbackMayRunLong(_instance: usize) -> i32 {
    TRUE
}

// ---- Processors, memory ----

/// Every processor running a thread of this process passes a memory
/// barrier: taking away a page's write access makes the kernel interrupt
/// them.
#[unsafe(no_mangle)]
pub extern "stdcall" fn FlushProcessWriteBuffers() {
    static PAGE: AtomicUsize = AtomicUsize::new(0);
    static BUSY: AtomicU32 = AtomicU32::new(0);
    while BUSY.swap(1, Ordering::Acquire) != 0 {
        unsafe { os2::DosSleep(0) };
    }
    let mut p = PAGE.load(Ordering::Relaxed);
    if p == 0 {
        p = crate::mem::VirtualAlloc(0, 0x1000, 0x3000, 4);
        PAGE.store(p, Ordering::Relaxed);
    }
    if p != 0 {
        let mut old = 0;
        unsafe {
            crate::mem::VirtualProtect(p, 0x1000, 4, &mut old);
            (p as *mut u32).write_volatile(1);
            crate::mem::VirtualProtect(p, 0x1000, 2, &mut old);
        }
    }
    BUSY.store(0, Ordering::Release);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VirtualAllocExNuma(h: u32, addr: usize, size: usize, ty: u32, prot: u32, _node: u32) -> usize {
    crate::extra::VirtualAllocEx(h, addr, size, ty, prot)
}

/// One group, 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessGroupAffinity(_h: u32, count: *mut u16, groups: *mut u16) -> i32 {
    unsafe {
        let room = *count;
        *count = 1;
        if room == 0 || groups.is_null() {
            return fail(err::INSUFFICIENT_BUFFER, FALSE);
        }
        *groups = 0;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetActiveProcessorGroupCount() -> u16 {
    1
}

/// PROCESS_MEMORY_COUNTERS(_EX): this process's committed memory and what
/// of it is in memory, as the Task Manager shows them. (Peaks and page
/// faults are not kept.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn K32GetProcessMemoryInfo(h: u32, info: *mut u32, cb: u32) -> i32 {
    if info.is_null() || (cb as usize) < 8 + 8 * size_of::<usize>() {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    let pid = crate::process::GetProcessId(h);
    let Some((committed, resident)) = memory_of(pid) else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe {
        core::ptr::write_bytes(info.cast::<u8>(), 0, cb as usize);
        *info = cb;
        let v = info.add(2).cast::<usize>();
        // PeakWorkingSetSize, WorkingSetSize, four quotas, PagefileUsage,
        // PeakPagefileUsage, PrivateUsage.
        *v = resident;
        *v.add(1) = resident;
        *v.add(6) = committed;
        *v.add(7) = committed;
        if cb as usize >= 8 + 9 * size_of::<usize>() {
            *v.add(8) = committed;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessMemoryInfo(h: u32, info: *mut u32, cb: u32) -> i32 {
    unsafe { K32GetProcessMemoryInfo(h, info, cb) }
}

// ---- Processes, threads, jobs ----

/// QueryFullProcessImageNameW(process, native, buffer, size).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryFullProcessImageNameW(h: u32, _native: u32, buf: *mut u16, n: *mut u32) -> i32 {
    unsafe {
        let mut b = alloc::vec![0u16; 520];
        let got = crate::toolhelp::GetModuleFileNameExW(h, 0, b.as_mut_ptr().cast(), 520);
        if got == 0 {
            return FALSE;
        }
        if *n <= got {
            return fail(err::INSUFFICIENT_BUFFER, FALSE);
        }
        core::ptr::copy_nonoverlapping(b.as_ptr(), buf, got as usize + 1);
        *n = got;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetThreadId(h: u32) -> u32 {
    if h == handles::CURRENT_THREAD {
        return GetCurrentThreadId();
    }
    match handles::get(h) {
        Some(handles::Obj::Wait(w)) => match w.read(|k| if let Kind::Thread { tid, .. } = k { *tid } else { 0 }) {
            0 => fail(err::INVALID_HANDLE, 0),
            t => t,
        },
        _ => fail(err::INVALID_HANDLE, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsProcessInJob(_process: u32, _job: u32, result: *mut i32) -> i32 {
    unsafe { *result = FALSE };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessHandleCount(_h: u32, n: *mut u32) -> i32 {
    unsafe { *n = handles::TABLE.with(|t| t.iter().filter(|x| x.is_some()).count()) as u32 };
    TRUE
}

/// The error mode is the process's here.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadErrorMode(mode: u32, old: *mut u32) -> i32 {
    let was = crate::misc::SetErrorMode(mode);
    if !old.is_null() {
        unsafe { *old = was };
    }
    TRUE
}

/// (Priority of memory and power: taken, without effect.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadInformation(_h: u32, _class: u32, _info: usize, _n: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessInformation(_h: u32, _class: u32, _info: usize, _n: u32) -> i32 {
    TRUE
}

/// No mitigation is on.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessMitigationPolicy(_h: u32, _policy: u32, buf: *mut u8, n: usize) -> i32 {
    unsafe { core::ptr::write_bytes(buf, 0, n) };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessMitigationPolicy(_policy: u32, _buf: usize, _n: usize) -> i32 {
    TRUE
}

/// The process ends at once, no handler asked.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RaiseFailFastException(rec: *const u32, _cx: usize, _flags: u32) {
    let code = if rec.is_null() { 0xc000_0602 } else { unsafe { *rec } };
    crate::process::TerminateProcess(handles::CURRENT_PROCESS, code);
}

// ---- Time, places ----

/// DYNAMIC_TIME_ZONE_INFORMATION: a TIME_ZONE_INFORMATION (172 bytes), the
/// key's name (128 characters) and whether daylight saving is off.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDynamicTimeZoneInformation(tz: *mut u8) -> u32 {
    unsafe {
        core::ptr::write_bytes(tz, 0, 432);
        let r = crate::time::GetTimeZoneInformation(tz.cast());
        // (The standard name is the key's name for most zones.)
        core::ptr::copy_nonoverlapping(tz.add(4), tz.add(172), 64);
        r
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryUnbiasedInterruptTime(t: *mut u64) -> i32 {
    let (mut c, mut f) = (0u64, 1u64);
    unsafe {
        crate::time::QueryPerformanceCounter(&mut c);
        crate::time::QueryPerformanceFrequency(&mut f);
        *t = (c as u128 * 10_000_000 / f.max(1) as u128) as u64;
    }
    TRUE
}

/// GEOID of the country; GetGeoInfo's ISO code (GEO_ISO2 4) for it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUserGeoID(_class: u32) -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserDefaultLocaleName(buf: *mut u16, n: i32) -> i32 {
    unsafe {
        // LOCALE_SNAME.
        let r = crate::text::GetLocaleInfoW(0x400, 0x5c, buf, n);
        if r != 0 {
            return r;
        }
        let mut w = to_wide(b"en-US");
        w.push(0);
        if (n as usize) < w.len() {
            return fail(err::INSUFFICIENT_BUFFER, 0);
        }
        core::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len());
        w.len() as i32
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLocaleInfoEx(_name: *const u16, ty: u32, buf: *mut u16, n: i32) -> i32 {
    unsafe { crate::text::GetLocaleInfoW(0x400, ty, buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CompareStringEx(_name: *const u16, flags: u32, a: *const u16, na: i32, b: *const u16, nb: i32, _v: usize, _r: usize, _p: usize) -> i32 {
    unsafe { crate::text::CompareStringW(0x400, flags, a, na, b, nb) }
}

// ---- Files ----

/// Alternate streams: a file has its data alone, which programs that ask
/// take for "no streams to copy".
#[unsafe(no_mangle)]
pub extern "stdcall" fn FindFirstStreamW(_name: *const u16, _level: u32, _data: usize, _flags: u32) -> usize {
    // ERROR_HANDLE_EOF
    fail(38, handles::INVALID_HANDLE_VALUE as i32 as isize as usize)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindNextStreamW(_h: u32, _data: usize) -> i32 {
    fail(38, FALSE)
}

/// (FILE_SKIP_COMPLETION_PORT_ON_SUCCESS is refused: a program does
/// without.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFileCompletionNotificationModes(_h: u32, flags: u8) -> i32 {
    if flags & 1 != 0 { fail(err::NOT_SUPPORTED, FALSE) } else { TRUE }
}

/// GetQueuedCompletionStatusEx: OVERLAPPED_ENTRYs of the key, the
/// OVERLAPPED, its Internal and the bytes.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetQueuedCompletionStatusEx(h: u32, entries: *mut [usize; 4], max: u32, got: *mut u32, ms: u32, _alertable: i32) -> i32 {
    let mut n = 0;
    while n < max {
        let (mut bytes, mut key, mut ov) = (0u32, 0usize, 0usize);
        let ok = unsafe { crate::pool::GetQueuedCompletionStatus(h, &mut bytes, &mut key, &mut ov, if n == 0 { ms } else { 0 }) };
        let e = if ok != 0 { 0 } else { crate::misc::GetLastError() };
        if ok == 0 && ov == 0 {
            break;
        }
        unsafe { *entries.add(n as usize) = [key, ov, if e == 0 { 0 } else { 0xc000_0001 }, bytes as usize] };
        n += 1;
    }
    unsafe { *got = n };
    if n == 0 {
        return FALSE;
    }
    set_error(0);
    TRUE
}

/// KB committed and in memory of a process (RS2API's list of processes).
fn memory_of(pid: u32) -> Option<(usize, usize)> {
    unsafe extern "C" {
        #[link_name = "RS2API.30"]
        fn Rs2QueryProcessInfo(buf: *mut u8, cb: u32, needed: *mut u32) -> u32;
    }
    let mut need = 0u32;
    let mut b = alloc::vec![0u8; 0x10000];
    let mut rc = unsafe { Rs2QueryProcessInfo(b.as_mut_ptr(), b.len() as u32, &mut need) };
    if need as usize > b.len() {
        b = alloc::vec![0u8; need as usize + 0x4000];
        rc = unsafe { Rs2QueryProcessInfo(b.as_mut_ptr(), b.len() as u32, &mut need) };
    }
    if rc != 0 { None } else { find(&b, pid) }
}

/// Rs2QueryProcessInfo's answer: the header's size, a record's and their
/// number; in a record the process, at 48 and 52 the KB.
fn find(b: &[u8], pid: u32) -> Option<(usize, usize)> {
    let at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);
    let (head, size, count) = (at(0)?, at(4)?, at(8)?);
    let r = (0..count).map(|i| head + i * size).find(|&r| at(r) == Some(pid as usize))?;
    Some((at(r + 48)? << 10, at(r + 52)? << 10))
}

// ---- Job objects ----
//
// A job is a handle and the processes put into it: TerminateJobObject ends
// those, the rest (limits, accounting, messages to a port) is accepted and
// does nothing. JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE does its work when the
// job's handle is closed (`job_closed`).

struct Job {
    handle: usize,
    kill: bool,
    pids: alloc::vec::Vec<u32>,
}

static JOBS: Global<alloc::vec::Vec<Job>> = Global::new(alloc::vec::Vec::new());

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateJobObjectW(sa: usize, name: *const u16) -> usize {
    let h = CreateEventExW(sa, name, 1, 0);
    if h != 0 {
        JOBS.with(|j| if !j.iter().any(|x| x.handle == h) { j.push(Job { handle: h, kill: false, pids: alloc::vec::Vec::new() }) });
    }
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateJobObjectA(sa: usize, name: *const u8) -> usize {
    let n = (!name.is_null()).then(|| { let mut v = to_wide(unsafe { crate::cstr(name) }); v.push(0); v });
    unsafe { CreateJobObjectW(sa, n.as_ref().map_or(core::ptr::null(), |v| v.as_ptr())) }
}

fn job<R>(h: usize, f: impl FnOnce(&mut Job) -> R) -> Option<R> {
    JOBS.with(|j| j.iter_mut().find(|x| x.handle == h).map(f))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AssignProcessToJobObject(h: usize, process: u32) -> i32 {
    let pid = crate::process::GetProcessId(process);
    if pid == 0 {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    match job(h, |j| j.pids.push(pid)) {
        Some(()) => TRUE,
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetInformationJobObject(h: usize, class: i32, info: *const u32, len: u32) -> i32 {
    // JobObjectBasicLimitInformation, JobObjectExtendedLimitInformation:
    // the limits' flags are at 16.
    let kill = matches!(class, 2 | 9) && len >= 20 && unsafe { *info.add(4) } & 0x2000 != 0;
    match job(h, |j| if matches!(class, 2 | 9) { j.kill = kill }) {
        Some(()) => TRUE,
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

/// All zeros: no limits, nothing counted.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryInformationJobObject(h: usize, class: i32, info: *mut u8, len: u32, ret: *mut u32) -> i32 {
    // (0: the job this process is in. There is none.)
    if h == 0 || info.is_null() {
        return fail(err::ACCESS_DENIED, FALSE);
    }
    let Some(kill) = job(h, |j| j.kill) else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe {
        core::ptr::write_bytes(info, 0, len as usize);
        if kill && matches!(class, 2 | 9) && len >= 20 {
            *(info.add(16) as *mut u32) = 0x2000;
        }
        if !ret.is_null() {
            *ret = len;
        }
    }
    TRUE
}

fn end_all(pids: alloc::vec::Vec<u32>, code: u32) {
    for pid in pids {
        // PROCESS_TERMINATE
        let p = crate::process::OpenProcess(1, FALSE, pid);
        if p != 0 {
            crate::process::TerminateProcess(p as u32, code);
            handles::CloseHandle(p as u32);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TerminateJobObject(h: usize, code: u32) -> i32 {
    match job(h, |j| core::mem::take(&mut j.pids)) {
        Some(p) => {
            end_all(p, code);
            TRUE
        }
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

/// CloseHandle: the job, if it is one, is gone.
pub fn job_closed(h: usize) {
    let j = JOBS.with(|j| j.iter().position(|x| x.handle == h).map(|i| j.remove(i)));
    if let Some(Job { kill: true, pids, .. }) = j {
        end_all(pids, 0);
    }
}

/// PRODUCT_PROFESSIONAL.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProductInfo(_major: u32, _minor: u32, _sp: u32, _spminor: u32, ty: *mut u32) -> i32 {
    if ty.is_null() {
        return FALSE;
    }
    unsafe { *ty = 0x30 };
    TRUE
}

/// NTDLL's keyed events: who waits and who releases meet at a key (0, or
/// STATUS_TIMEOUT).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32Keyed(key: usize, ms: u32, release: u32) -> u32 {
    static WAITERS: Global<VecDeque<(usize, Arc<Waitable>)>> = Global::new(VecDeque::new());
    static RELEASERS: Global<VecDeque<(usize, Arc<Waitable>)>> = Global::new(VecDeque::new());
    let (mine, others) = if release != 0 { (&RELEASERS, &WAITERS) } else { (&WAITERS, &RELEASERS) };
    let ev = event();
    static ONE: Global<()> = Global::new(());
    let other = ONE.with(|_| {
        let o = others.with(|v| v.iter().position(|(k, _)| *k == key).and_then(|i| v.remove(i)));
        if o.is_none() {
            mine.with(|v| v.push_back((key, ev.clone())));
        }
        o
    });
    if let Some((_, o)) = other {
        signal(&o);
        return 0;
    }
    if wait(core::slice::from_ref(&ev), false, ms) == WAIT_OBJECT_0 {
        return 0;
    }
    let listed = mine.with(|v| v.iter().position(|(_, e)| Arc::ptr_eq(e, &ev)).and_then(|i| v.remove(i)).is_some());
    if listed { 0x102 } else { 0 }
}

/// W32SOCK's AFD: a poll with this device handle has ended.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32Completed(device: u32, ov: usize, status: u32, n: u32) {
    if let Some(hf) = handles::file(device) {
        crate::pool::transferred(hf, ov, 0, n, if status == 0 { 0 } else { 995 });
    }
}
