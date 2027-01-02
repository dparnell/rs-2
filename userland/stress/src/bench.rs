//! Kernel microbenchmarks (`STRESS bench`): the time each core path takes,
//! in microseconds per operation (DosTmrQueryTime), for comparing kernel
//! builds. Checks nothing; prints one `BENCH name: N.NN us/op (count)`
//! line per measurement.

use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering};

use os2::*;

use crate::{join, run_child, thread};

fn now() -> u64 {
    let mut t = 0u64;
    unsafe { DosTmrQueryTime(&mut t) };
    t
}

fn freq() -> u64 {
    let mut f = 0u32;
    unsafe { DosTmrQueryFreq(&mut f) };
    f.max(1) as u64
}

/// The part of a name that selects benchmarks (empty: all of them).
struct Filter(AtomicU32, AtomicU32);

impl Filter {
    fn set(&self, f: &str) {
        let f = alloc::string::String::from(f).leak();
        self.0.store(f.as_ptr() as u32, Ordering::Relaxed);
        self.1.store(f.len() as u32, Ordering::Relaxed);
    }

    fn wants(&self, name: &str) -> bool {
        let (p, n) = (self.0.load(Ordering::Relaxed), self.1.load(Ordering::Relaxed));
        if n == 0 {
            return true;
        }
        let f = unsafe { core::slice::from_raw_parts(p as *const u8, n as usize) };
        name.as_bytes().windows(f.len()).any(|w| w.eq_ignore_ascii_case(f))
    }
}

static FILTER: Filter = Filter(AtomicU32::new(0), AtomicU32::new(0));

/// Time `n` runs of `f` (after a few warm-up runs) and print the result.
fn bench(name: &str, n: u32, mut f: impl FnMut(u32)) {
    if !FILTER.wants(name) {
        return;
    }
    for i in 0..(n / 16).clamp(1, 8) {
        f(i);
    }
    let t0 = now();
    for i in 0..n {
        f(i);
    }
    let dt = now().wrapping_sub(t0);
    report(name, n, dt);
}

fn report(name: &str, n: u32, ticks: u64) {
    // Hundredths of a microsecond per operation.
    let c = ticks * 100_000_000 / freq() / n.max(1) as u64;
    println!("BENCH {name}: {}.{:02} us/op ({n})", c / 100, c % 100);
}

static PING: AtomicU32 = AtomicU32::new(0);
static PONG: AtomicU32 = AtomicU32::new(0);
static ROUNDS: AtomicU32 = AtomicU32::new(0);

/// The other side of the semaphore ping-pong.
unsafe extern "C" fn ponger(_: u32) {
    let (ping, pong) = (PING.load(Ordering::Relaxed), PONG.load(Ordering::Relaxed));
    for _ in 0..ROUNDS.load(Ordering::Relaxed) {
        let mut c = 0;
        unsafe {
            DosWaitEventSem(ping, SEM_INDEFINITE_WAIT);
            DosResetEventSem(ping, &mut c);
            DosPostEventSem(pong);
        }
    }
}

unsafe extern "C" fn nothing(_: u32) {}

static SHARED: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn mutex_hammer(n: u32) {
    let m = SHARED.load(Ordering::Relaxed);
    for _ in 0..n {
        unsafe {
            DosRequestMutexSem(m, SEM_INDEFINITE_WAIT);
            DosReleaseMutexSem(m);
        }
    }
}

/// The file the file benchmarks use: `X:\BENCH.TMP`, on drive C: unless
/// `STRESS bench X:` names another (to compare file systems).
static DRIVE: AtomicU32 = AtomicU32::new(b'C' as u32);

fn bench_file() -> [u8; 13] {
    let mut f = *b"C:\\BENCH.TMP\0";
    f[0] = DRIVE.load(Ordering::Relaxed) as u8;
    f
}

/// Only the benchmarks whose names contain `filter`; with `forever`,
/// again and again.
pub fn run_some(filter: &str, forever: bool) {
    // A drive first (`D:` or `D:PathInfo`): only file benchmarks, with
    // their file on that drive.
    let b = filter.as_bytes();
    let filter = if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        DRIVE.store(b[0].to_ascii_uppercase() as u32, Ordering::Relaxed);
        if b.len() == 2 { "file:" } else { &filter[2..] }
    } else {
        filter
    };
    FILTER.set(filter);
    loop {
        run();
        if !forever {
            break;
        }
    }
}

pub fn run() {
    // Calls that do (almost) nothing: the gate, dispatch and return.
    bench("null call (DosQueryCurrentDisk)", 20000, |_| {
        let (mut d, mut m) = (0, 0);
        unsafe { DosQueryCurrentDisk(&mut d, &mut m) };
    });
    bench("DosQuerySysInfo", 20000, |_| {
        let mut v = 0u32;
        unsafe { DosQuerySysInfo(14, 14, &mut v, 4) };
    });
    bench("DosSleep(0)", 5000, |_| unsafe {
        DosSleep(0);
    });

    // Semaphores without contention.
    let mut ev = 0;
    unsafe { DosCreateEventSem(null(), &mut ev, 0, 0) };
    bench("event post+reset", 20000, |_| {
        let mut c = 0;
        unsafe {
            DosPostEventSem(ev);
            DosResetEventSem(ev, &mut c);
        }
    });
    let mut mtx = 0;
    unsafe { DosCreateMutexSem(null(), &mut mtx, 0, 0) };
    bench("mutex request+release", 20000, |_| unsafe {
        DosRequestMutexSem(mtx, SEM_INDEFINITE_WAIT);
        DosReleaseMutexSem(mtx);
    });

    if FILTER.wants("sem ping-pong round trip") {
        ping_pong();
    }
    if FILTER.wants("mutex, 2 threads") {
        contended();
    }
    unsafe {
        DosCloseEventSem(ev);
        DosCloseMutexSem(mtx);
    }
    burst();
    rest();
}

fn ping_pong() {
    // Two threads handing a token back and forth: two switches a round.
    let (mut ping, mut pong) = (0, 0);
    unsafe {
        DosCreateEventSem(null(), &mut ping, 0, 0);
        DosCreateEventSem(null(), &mut pong, 0, 0);
    }
    PING.store(ping, Ordering::Relaxed);
    PONG.store(pong, Ordering::Relaxed);
    let rounds = 5000;
    ROUNDS.store(rounds, Ordering::Relaxed);
    let t = thread(ponger, 0);
    let t0 = now();
    for _ in 0..rounds {
        let mut c = 0;
        unsafe {
            DosPostEventSem(ping);
            DosWaitEventSem(pong, SEM_INDEFINITE_WAIT);
            DosResetEventSem(pong, &mut c);
        }
    }
    report("sem ping-pong round trip", rounds, now().wrapping_sub(t0));
    join(t);
    unsafe {
        DosCloseEventSem(ping);
        DosCloseEventSem(pong);
    }
}

static BURST: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
static AWAKE: AtomicU32 = AtomicU32::new(0);
const SLEEPERS: u32 = 3;

unsafe extern "C" fn burst_sleeper(rounds: u32) {
    for r in 0..rounds {
        unsafe { DosWaitEventSem(BURST[r as usize & 1].load(Ordering::Relaxed), SEM_INDEFINITE_WAIT) };
        AWAKE.fetch_add(1, Ordering::SeqCst);
        // At work until the others are too: each needs a CPU of its own.
        while AWAKE.load(Ordering::SeqCst) < (r + 1) * SLEEPERS {}
    }
}

/// One post that wakes several threads while this one goes on computing:
/// until the last of them runs, in the middle and at worst.
fn burst() {
    const NAME: &str = "wake 3 at once, until the last runs";
    if !FILTER.wants(NAME) {
        return;
    }
    for e in &BURST {
        let mut h = 0;
        unsafe { DosCreateEventSem(null(), &mut h, 0, 0) };
        e.store(h, Ordering::Relaxed);
    }
    AWAKE.store(0, Ordering::SeqCst);
    const ROUNDS: u32 = 400;
    let ts: alloc::vec::Vec<u32> = (0..SLEEPERS).map(|_| thread(burst_sleeper, ROUNDS)).collect();
    let mut took = alloc::vec::Vec::new();
    for r in 0..ROUNDS {
        // Time for them to go to sleep.
        let t = now();
        while now().wrapping_sub(t) < freq() / 1000 {}
        let (this, other) = (&BURST[r as usize & 1], &BURST[r as usize + 1 & 1]);
        let mut c = 0;
        unsafe { DosResetEventSem(other.load(Ordering::Relaxed), &mut c) };
        let t0 = now();
        unsafe { DosPostEventSem(this.load(Ordering::Relaxed)) };
        while AWAKE.load(Ordering::SeqCst) < (r + 1) * SLEEPERS {}
        took.push(now().wrapping_sub(t0));
    }
    for t in ts {
        join(t);
    }
    let late: alloc::vec::Vec<usize> = took.iter().enumerate().filter(|x| *x.1 > freq() / 1000).map(|x| x.0).collect();
    took.sort_unstable();
    let us = |t: u64| t * 1_000_000 / freq();
    println!("BENCH {NAME}: {} us, 95 in 100 below {}, worst {}; over 1 ms: {} of {ROUNDS}, rounds {:?}", us(took[took.len() / 2]), us(took[took.len() * 95 / 100]), us(took[took.len() - 1]), late.len(), &late[..late.len().min(12)]);
    for e in &BURST {
        unsafe { DosCloseEventSem(e.load(Ordering::Relaxed)) };
    }
}

fn contended() {
    let mut mtx = 0;
    unsafe { DosCreateMutexSem(null(), &mut mtx, 0, 0) };

    // Contended mutex: two threads taking turns.
    SHARED.store(mtx, Ordering::Relaxed);
    let per = 5000;
    let t0 = now();
    let (a, b) = (thread(mutex_hammer, per), thread(mutex_hammer, per));
    join(a);
    join(b);
    report("mutex, 2 threads", per * 2, now().wrapping_sub(t0));
    unsafe { DosCloseMutexSem(mtx) };
}

fn rest() {

    // Threads.
    bench("thread create+exit+wait", 300, |_| {
        join(thread(nothing, 0));
    });

    // Memory.
    bench("DosAllocMem+DosFreeMem 64 KB", 5000, |_| {
        let mut p = null_mut();
        unsafe {
            DosAllocMem(&mut p, 65536, PAG_READ | PAG_WRITE | PAG_COMMIT);
            DosFreeMem(p);
        }
    });
    if FILTER.wants("commit + first touch + decommit, per page") {
        commit();
    }
    if FILTER.wants("first touch of committed page (fault)") {
        touch();
    }
    files();
    directories();
    streams();
    bench("DosLoadModule+DosFreeModule (HELPMGR)", 40, |_| unsafe {
        let (mut fail, mut h) = ([0u8; 64], 0);
        DosLoadModule(fail.as_mut_ptr(), 64, b"HELPMGR\0".as_ptr(), &mut h);
        DosFreeModule(h);
    });
    bench("DosExecPgm sync (FUZZ64, 64-bit)", 20, |_| {
        // (Without a seed it ends at once.)
        let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
        let mut fail = [0u8; 64];
        unsafe { DosExecPgm(fail.as_mut_ptr(), 64, EXEC_SYNC, b"FUZZ64\0\0".as_ptr(), null(), &mut res, b"C:\\RS2\\FUZZ64.EXE\0".as_ptr()) };
    });
    bench("DosExecPgm sync (STRESS -child exit)", 40, |_| {
        run_child("exit 0");
    });
    if FILTER.wants("DosExecPgm sync (NE: IBM ATTRIB)") {
        exec_ne();
    }
}

/// Start of a 16-bit (NE) program: IBM's ATTRIB, when the test disk has
/// it, with its output to NUL.
fn exec_ne() {
    let prog = b"C:\\IBM\\ATTRIB.EXE\0";
    let block = b"ATTRIB\0C:\\NONE.XYZ\0\0";
    let (mut nul, mut action) = (0, 0);
    let rc = unsafe {
        DosOpen(b"NUL\0".as_ptr(), &mut nul, &mut action, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE, null_mut())
    };
    if rc != 0 {
        println!("BENCH NE exec skipped: NUL rc {rc}");
        return;
    }
    // Keep stdout and stderr, then point them at NUL.
    let (mut out, mut err) = (0xffff_ffffu32, 0xffff_ffffu32);
    let (mut one, mut two) = (1u32, 2u32);
    unsafe {
        DosDupHandle(1, &mut out);
        DosDupHandle(2, &mut err);
        DosDupHandle(nul, &mut one);
        DosDupHandle(nul, &mut two);
    }
    let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
    let mut fail = [0u8; 64];
    let mut first = 0;
    let n = 40;
    let mut t0 = 0;
    for i in 0..n + 2 {
        // (Two warm-up runs.)
        if i == 2 {
            t0 = now();
        }
        let rc = unsafe { DosExecPgm(fail.as_mut_ptr(), 64, EXEC_SYNC, block.as_ptr(), null(), &mut res, prog.as_ptr()) };
        if first == 0 {
            first = rc + 1;
        }
    }
    let dt = now().wrapping_sub(t0);
    unsafe {
        DosDupHandle(out, &mut one);
        DosDupHandle(err, &mut two);
        DosClose(out);
        DosClose(err);
        DosClose(nul);
    }
    report("DosExecPgm sync (NE: IBM ATTRIB)", n, dt);
    if first != 1 {
        println!("BENCH NE exec: DosExecPgm rc {}", first.wrapping_sub(1));
    }
}

fn commit() {
    let pages = 1024u32;
    let mut p = null_mut();
    unsafe { DosAllocMem(&mut p, pages * 4096, PAG_READ | PAG_WRITE) };
    let t0 = now();
    for _ in 0..4 {
        unsafe {
            DosSetMem(p, pages * 4096, PAG_COMMIT | PAG_READ | PAG_WRITE);
            for i in 0..pages {
                p.add((i * 4096) as usize).write_volatile(1);
            }
            DosSetMem(p, pages * 4096, PAG_DECOMMIT);
        }
    }
    report("commit + first touch + decommit, per page", pages * 4, now().wrapping_sub(t0));
    unsafe { DosFreeMem(p) };
}

fn touch() {
    let mut p = null_mut();
    unsafe { DosAllocMem(&mut p, 16 << 20, PAG_READ | PAG_WRITE | PAG_COMMIT) };
    let t0 = now();
    for i in 0..4096u32 {
        unsafe { p.add((i * 4096) as usize).write_volatile(1) };
    }
    report("first touch of committed page (fault)", 4096, now().wrapping_sub(t0));
    unsafe { DosFreeMem(p) };
}

fn files() {
    if !["file: open+close", "file: DosQueryPathInfo", "file: read 512", "file: read 64", "file: write 4"].iter().any(|n| FILTER.wants(n)) {
        return;
    }
    let file = bench_file();
    // Files: a 256 KB file read through the cache.
    let mut buf = alloc::vec![0x5au8; 65536];
    let mut hf = 0;
    let mut action = 0;
    let rc = unsafe {
        DosOpen(
            file.as_ptr(),
            &mut hf,
            &mut action,
            0,
            FILE_NORMAL,
            OPEN_ACTION_CREATE_IF_NEW | OPEN_ACTION_REPLACE_IF_EXISTS,
            OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE,
            null_mut(),
        )
    };
    if rc != 0 {
        println!("BENCH files skipped: DosOpen rc {rc}");
    } else {
        let mut n = 0;
        for _ in 0..4 {
            unsafe { DosWrite(hf, buf.as_ptr(), 65536, &mut n) };
        }
        unsafe { DosClose(hf) };
        bench("file: open+close", 2000, |_| unsafe {
            let (mut h, mut a) = (0, 0);
            DosOpen(file.as_ptr(), &mut h, &mut a, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_SHARE_DENYNONE, null_mut());
            DosClose(h);
        });
        let mut st = [0u8; 64];
        bench("file: DosQueryPathInfo", 2000, |_| unsafe {
            DosQueryPathInfo(file.as_ptr(), 1, st.as_mut_ptr(), 24);
        });
        let (mut h, mut a) = (0, 0);
        unsafe { DosOpen(file.as_ptr(), &mut h, &mut a, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_SHARE_DENYNONE, null_mut()) };
        bench("file: read 512 B (cached)", 10000, |i| unsafe {
            let mut got = 0;
            if i % 512 == 0 {
                DosSetFilePtr(h, 0, FILE_BEGIN, &mut got);
            }
            DosRead(h, buf.as_mut_ptr(), 512, &mut got);
        });
        bench("file: read 64 KB (cached)", 400, |_| unsafe {
            let mut got = 0;
            DosSetFilePtr(h, 0, FILE_BEGIN, &mut got);
            DosRead(h, buf.as_mut_ptr(), 65536, &mut got);
        });
        bench("file: write 4 KB (cached)", 2000, |i| unsafe {
            let mut got = 0;
            if i % 64 == 0 {
                DosSetFilePtr(h, 0, FILE_BEGIN, &mut got);
            }
            DosWrite(h, buf.as_ptr(), 4096, &mut got);
        });
        unsafe {
            DosClose(h);
            DosDelete(file.as_ptr());
        }
    }
}

/// A path below the directory the benchmarks fill, `X:\\BENCHD`.
fn path(name: &str) -> alloc::string::String {
    alloc::format!("{}:\\BENCHD{name}\0", DRIVE.load(Ordering::Relaxed) as u8 as char)
}

fn create(name: &str) -> u32 {
    let (mut h, mut a) = (0, 0);
    let how = OPEN_ACTION_CREATE_IF_NEW | OPEN_ACTION_REPLACE_IF_EXISTS;
    unsafe { DosOpen(path(name).as_ptr(), &mut h, &mut a, 0, FILE_NORMAL, how, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE, null_mut()) };
    h
}

/// Many files in one directory, and a large one.
fn directories() {
    const N: u32 = 600;
    let all = ["file: create (1st 200)", "file: create (3rd 200)", "file: list 600", "file: missing name", "file: move", "file: delete", "file: write 8 MB", "file: read 8 MB", "file: extend"];
    if !all.iter().any(|n| FILTER.wants(n)) {
        return;
    }
    unsafe { DosCreateDir(path("").as_ptr(), null_mut()) };
    let mut t = [0u64; 4];
    for i in 0..N {
        if i % 200 == 0 {
            t[(i / 200) as usize] = now();
        }
        unsafe { DosClose(create(&alloc::format!("\\FILE{i:04}.TXT"))) };
    }
    t[3] = now();
    if unsafe { DosQueryPathInfo(path("\\FILE0599.TXT").as_ptr(), 1, [0u8; 64].as_mut_ptr(), 24) } != 0 {
        println!("BENCH directories: no file was made");
    }
    report("file: create (1st 200)", 200, t[1].wrapping_sub(t[0]));
    report("file: create (3rd 200)", 200, t[3].wrapping_sub(t[2]));
    let mut buf = alloc::vec![0u8; 65536];
    bench("file: list 600, per file", 8 * N, |i| unsafe {
        if i % N == 0 {
            let (mut h, mut n) = (0xffff_ffff, 100);
            let mut rc = DosFindFirst(path("\\*").as_ptr(), &mut h, 0x37, buf.as_mut_ptr(), 65536, &mut n, 1);
            while rc == 0 {
                n = 100;
                rc = DosFindNext(h, buf.as_mut_ptr(), 65536, &mut n);
            }
            DosFindClose(h);
        }
    });
    bench("file: missing name", 400, |i| unsafe {
        DosQueryPathInfo(path(&alloc::format!("\\NOSUCH{i}")).as_ptr(), 1, buf.as_mut_ptr(), 24);
    });
    let t0 = now();
    for i in 0..200 {
        unsafe { DosMove(path(&alloc::format!("\\FILE{i:04}.TXT")).as_ptr(), path(&alloc::format!("\\OTHER{i:03}.TXT")).as_ptr()) };
    }
    report("file: move", 200, now().wrapping_sub(t0));
    let t0 = now();
    for i in 0..N {
        let n = if i < 200 { alloc::format!("\\OTHER{i:03}.TXT") } else { alloc::format!("\\FILE{i:04}.TXT") };
        unsafe { DosDelete(path(&n).as_ptr()) };
    }
    report("file: delete", N, now().wrapping_sub(t0));
    let h = create("\\large");
    let mut n = 0;
    let t0 = now();
    for _ in 0..128 {
        unsafe { DosWrite(h, buf.as_ptr(), 65536, &mut n) };
    }
    unsafe { DosResetBuffer(h) };
    report("file: write 8 MB and flush, per 64 KB", 128, now().wrapping_sub(t0));
    let t0 = now();
    unsafe { DosSetFilePtr(h, 0, FILE_BEGIN, &mut n) };
    for _ in 0..128 {
        unsafe { DosRead(h, buf.as_mut_ptr(), 65536, &mut n) };
    }
    report("file: read 8 MB, per 64 KB", 128, now().wrapping_sub(t0));
    unsafe { DosClose(h) };
    let h = create("\\large");
    bench("file: extend by 100 bytes", 4000, |_| unsafe {
        DosWrite(h, buf.as_ptr(), 100, &mut n);
    });
    unsafe {
        DosClose(h);
        DosDelete(path("\\large").as_ptr());
        DosDeleteDir(path("").as_ptr());
    }
}

static PIPE: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn drain(_: u32) {
    let mut b = alloc::vec![0u8; 4096];
    let mut n = 1;
    while n != 0 && unsafe { DosRead(PIPE.load(Ordering::Relaxed), b.as_mut_ptr(), 4096, &mut n) } == 0 {}
}

/// Pipes and shared memory.
fn streams() {
    let (mut r, mut w, mut n) = (0, 0, 0);
    let mut b = alloc::vec![0u8; 4096];
    unsafe { DosCreatePipe(&mut r, &mut w, 8192) };
    bench("pipe: write+read 100 bytes, one thread", 5000, |_| unsafe {
        DosWrite(w, b.as_ptr(), 100, &mut n);
        DosRead(r, b.as_mut_ptr(), 100, &mut n);
    });
    PIPE.store(r, Ordering::Relaxed);
    let t = thread(drain, 0);
    bench("pipe: 4 KB to another thread", 3000, |_| unsafe {
        DosWrite(w, b.as_ptr(), 4096, &mut n);
    });
    unsafe { DosClose(w) };
    join(t);
    unsafe { DosClose(r) };
    bench("DosAllocSharedMem+DosFreeMem 64 KB, named", 2000, |_| unsafe {
        let mut p = null_mut();
        DosAllocSharedMem(&mut p, b"\\SHAREMEM\\BENCH\0".as_ptr(), 65536, PAG_READ | PAG_WRITE | PAG_COMMIT);
        DosFreeMem(p);
    });
}
