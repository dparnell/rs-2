//! `STRESS fuzz [SECONDS [SEED]]`: kernel calls with wrong arguments.
//!
//! Children call gate slots (every kernel-implemented module, 16-bit entry
//! points too) with arguments that are small numbers, handles, valid and
//! nearly valid pointers, huge lengths and noise. What the calls return
//! does not matter, nor how a child dies: the kernel must survive, a child
//! must die when it is killed, and nothing may be left behind.
//! A child is `STRESS -child fuzz SEED`; the same seed makes the same
//! calls. `STRESS fuzz64 [SECONDS [SEED]]` does the same from 64-bit code
//! (FUZZ64.EXE, userland64/fuzz64).

use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use os2::*;

use crate::{check, counters, join, ms, start_child, thread, Rng};

/// Where the gate is (kernel/src/vm.rs).
const GATE_BASE: u32 = 0x1ffe_0000;
/// Gate slots per module, and bytes per slot (kernel/src/loader/gate.rs).
const ORDINALS: u32 = 2048;
const SLOT: u32 = 4;

/// Calls that end the machine or the test itself, or act on every process:
/// shutting down, killing by process ID (the parent's is small), setting
/// the clock, display mode or priorities, loading kernel modules.
const NOT: &[(u32, u32)] = &[
    (0, 5), (0, 10), (0, 11), (0, 28), (0, 120), (0, 206), (0, 212), (0, 234), (0, 235), (0, 236), (0, 292), (0, 415),
    // A must-complete section nobody leaves cannot be killed, on OS/2 either.
    (0, 380),
    // Signals to a process by its number: the parent's, for one.
    (0, 14), (0, 21), (0, 379),
    (8, 4), (8, 7), (8, 23), (8, 26), (8, 27), (8, 28), (8, 29), (8, 436), (8, 440), (8, 441), (8, 445), (8, 801), (8, 802), (8, 803), (8, 805),
];

/// Ordinals worth calling, by module: (module, first, last, weight).
const RANGES: &[(u32, u32, u32, u32)] = &[
    (0, 200, 600, 60),
    (0, 1, 199, 6),
    (0, 601, 1000, 6),
    (0, 1001, 2047, 1),
    (1, 1, 80, 2),
    (2, 1, 40, 2),
    (3, 1, 40, 2),
    (4, 1, 12, 5),
    (5, 1, 12, 4),
    (6, 1, 60, 3),
    (7, 1, 40, 6),
    (8, 1, 31, 6),
    (8, 100, 312, 12),
    (8, 400, 501, 6),
    (8, 600, 726, 6),
    (8, 804, 842, 3),
    (9, 1, 20, 2),
];

fn pick(r: &mut Rng) -> (u32, u32) {
    let all: u32 = RANGES.iter().map(|x| x.3).sum();
    loop {
        let mut n = r.below(all);
        for &(m, lo, hi, w) in RANGES {
            if n < w {
                let o = lo + r.below(hi - lo + 1);
                if NOT.contains(&(m, o)) {
                    break;
                }
                return (m, o);
            }
            n -= w;
        }
    }
}

const STRINGS: &[&[u8]] = &[
    b"C:\\FUZZ.TMP\0", b"\\SEM32\\FUZZ\0", b"\\SHAREMEM\\FUZZ\0", b"\\PIPE\\FUZZ\0", b"\\QUEUES\\FUZZ\0", b"C:\\*.*\0", b"NUL\0",
    b"CON\0", b"C:\0", b"DOSCALLS\0", b"\0", b"C:\\A\\..\\..\\B\0", b"\\\\X\\Y\\Z\0", b"PATH\0", b"C:\\RS2\0",
];

/// One argument. `buf` is 64 KB of the child's own memory, followed by
/// memory that is not there.
fn arg(r: &mut Rng, buf: u32) -> u32 {
    let word = |r: &mut Rng| r.next() ^ r.next() << 16;
    match r.below(24) {
        0..=4 => r.below(8),
        5 => r.below(300),
        6 | 7 => buf + (r.below(0x1_0000) & !3),
        8 | 9 => buf + r.below(0x100) * 0x100,
        10 => buf + 0x1_0000 - r.below(16),
        11 | 12 => {
            let s = STRINGS[r.below(STRINGS.len() as u32) as usize];
            s.as_ptr() as u32
        }
        13 => [0xffff_ffff, 0xffff_fffe, 0xffff_fff0, 0xffff_f000][r.below(4) as usize],
        14 => [0x7fff_ffff, 0x8000_0000, 0x4000_0000, 0x2000_0000][r.below(4) as usize],
        15 => 1 << r.below(32),
        16 => (1u32 << r.below(32)).wrapping_sub(1),
        17 => 0x1_0000 * r.below(0x2000),
        18 => 512 * r.below(256),
        // A handle of a semaphore, a queue or shared memory.
        19 => 0x8000_0000 + r.below(16),
        20 => 0x8001_0000 + r.below(16),
        21 => (buf / 0x1_0000) << 19 | 0x7_0000 | r.below(0x1_0000),
        22 => arg as *const () as u32,
        _ => word(r),
    }
}

/// `STRESS -child fuzz SEED`.
pub fn child(seed: u32) -> u32 {
    let mut r = Rng(seed.wrapping_mul(0x9e37_79b9) ^ 0x5bd1_e995);
    let mut p = null_mut();
    unsafe {
        // No pop-up when a call's damage ends the child.
        DosError(2);
        // Its writes to the screen are noise, on the log too.
        let (mut nul, mut action) = (0, 0);
        DosOpen(b"NUL\0".as_ptr(), &mut nul, &mut action, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE, null_mut());
        for h in [0u32, 1, 2] {
            let mut h = h;
            DosDupHandle(nul, &mut h);
        }
        DosAllocMem(&mut p, 0x1_0000, PAG_READ | PAG_WRITE | PAG_COMMIT);
    }
    let buf = p as u32;
    for i in 0..0x4000u32 {
        // Noise a structure read from here is made of.
        let v = arg(&mut r, buf);
        unsafe { (buf as *mut u32).add(i as usize).write_volatile(v) };
    }
    for _ in 0..400 {
        let (m, o) = pick(&mut r);
        let mut a = [0u32; 10];
        a.iter_mut().for_each(|x| *x = arg(&mut r, buf));
        let slot = GATE_BASE + (m * ORDINALS + o) * SLOT;
        type F = unsafe extern "C" fn(u32, u32, u32, u32, u32, u32, u32, u32, u32, u32) -> u32;
        let f: F = unsafe { core::mem::transmute(slot as usize) };
        unsafe { f(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9]) };
    }
    0
}

/// The children are FUZZ64.EXE.
static WIDE: AtomicBool = AtomicBool::new(false);

fn start_wide(seed: u32) -> u32 {
    let args = alloc::format!("FUZZ64\0{seed}\0\0");
    let mut fail = [0u8; 64];
    let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
    let rc = unsafe { DosExecPgm(fail.as_mut_ptr(), 64, EXEC_ASYNCRESULT, args.as_ptr(), core::ptr::null(), &mut res, b"C:\\RS2\\FUZZ64.EXE\0".as_ptr()) };
    if rc != 0 {
        println!("  FUZZ64: rc {rc}");
        return 0;
    }
    res.code_terminate
}

static SEED: AtomicU32 = AtomicU32::new(1);
static END: AtomicU32 = AtomicU32::new(0);
static RAN: AtomicU32 = AtomicU32::new(0);
static STUCK: AtomicU32 = AtomicU32::new(0);

/// The end of child `pid` within `limit` ms.
fn ended(pid: u32, limit: u32) -> bool {
    let t0 = ms();
    loop {
        let mut res = ResultCodes { code_terminate: 0, code_result: 0 };
        let mut got = 0;
        if unsafe { DosWaitChild(DCWA_PROCESS, DCWW_NOWAIT, &mut res, &mut got, pid) } != 129 {
            return true;
        }
        if ms().wrapping_sub(t0) >= limit {
            return false;
        }
        unsafe { DosSleep(4) };
    }
}

unsafe extern "C" fn runner(_: u32) {
    while (END.load(Ordering::Relaxed).wrapping_sub(ms()) as i32) > 0 {
        let seed = SEED.fetch_add(1, Ordering::Relaxed);
        let pid = if WIDE.load(Ordering::Relaxed) { start_wide(seed) } else { start_child(&alloc::format!("fuzz {seed}")) };
        if pid == 0 {
            unsafe { DosSleep(50) };
            continue;
        }
        // Most calls that wait do so for ever.
        if !ended(pid, 150) {
            unsafe { DosKillProcess(0, pid) };
            if !ended(pid, 10_000) {
                println!("FUZZ: seed {seed} (pid {pid}) does not die");
                STUCK.fetch_add(1, Ordering::Relaxed);
            }
        }
        if RAN.fetch_add(1, Ordering::Relaxed) % 100 == 99 {
            println!("FUZZ: up to seed {seed}");
            check("fuzz: the kernel is alive", true);
        }
    }
}

/// How long.
static SECONDS: AtomicU32 = AtomicU32::new(40);

/// How long and from which seed on (`STRESS fuzz 30 1000`).
pub fn set(seconds: Option<u32>, seed: Option<u32>) {
    if let Some(s) = seconds {
        SECONDS.store(s, Ordering::Relaxed);
    }
    if let Some(s) = seed {
        SEED.store(s, Ordering::Relaxed);
    }
}

pub fn run_wide() {
    WIDE.store(true, Ordering::Relaxed);
    run();
}

pub fn run() {
    let before = counters();
    let first = SEED.load(Ordering::Relaxed);
    END.store(ms() + SECONDS.load(Ordering::Relaxed) * 1000, Ordering::Relaxed);
    let t = [thread(runner, 0), thread(runner, 0), thread(runner, 0), thread(runner, 0)];
    t.iter().for_each(|&t| {
        join(t);
    });
    println!("FUZZ: seeds {first} to {}", SEED.load(Ordering::Relaxed) - 1);
    check("fuzz: every child died when killed", STUCK.load(Ordering::Relaxed) == 0);
    crate::settle();
    let after = counters();
    println!("FUZZ before {before:?}\nFUZZ after  {after:?}");
    // A call may have started PM: PMSRV and PMVIOWIN stay, with a few
    // threads and semaphores.
    let pm = after.processes > before.processes && after.processes <= before.processes + 2;
    if pm {
        println!("FUZZ: PM was started");
        return;
    }
    check("fuzz: no processes or threads left", after.process_objects <= before.process_objects && after.threads <= before.threads);
    check("fuzz: no semaphores, shared memory, files or queues left",
        after.sems32 <= before.sems32 && after.sems16 <= before.sems16 && after.shared_mem <= before.shared_mem
            && after.open_files <= before.open_files && after.queues <= before.queues && after.timers <= before.timers
            && after.file_locks <= before.file_locks);
}
