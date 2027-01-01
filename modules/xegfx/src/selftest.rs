//! `/TEST`: exercise the render engine, each check logged as PASS or
//! FAIL.
//!
//! 1. workarounds: the GT's and the engine's read back by the CPU, the
//!    context's by the context itself;
//! 2. 1000 requests, each storing a value;
//! 3. a batch of 64 stores through the global GTT;
//! 4. waiting: how long after the GPU is done a sleeping thread runs on;
//! 5. a hang and a command the engine refuses: reset, and work after it;
//! 6. memory for programs: registers a context keeps to itself, PAT and MOCS, batches in address spaces of
//!    their own, stray writes, page table boundaries, unbinding, a
//!    context that hangs banned;
//! 7. four threads at once, while a fifth hangs the GPU;
//! 8. everything given back;
//! 9. sleep: the GT in RC6 when idle, and the workarounds and the work
//!    right after it;
//! 10. the display, by the checksum of what the pipe sends: a copy of the
//!    picture flipped to looks the same, one pixel more or less does not,
//!    and the cursor looks like the same pixels drawn in the picture;
//! 11. resolutions: one colour looks the same at each; the lower screen of
//!    a desktop that goes on there, by its link, its pipe's checksum and
//!    the panel's own; the cursor there.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::mem::{self, Bo, Cache, Vm};
use crate::regs::*;
use rs2_ddk::display::Display as _;

use crate::{context_banned, context_create, context_destroy, dump, exec, gen12, kms, os, power, run, submit, timestamp, wait_seqno, with};
use crate::{Error, Mmio, KERNEL_CTX};

const VA_X: u64 = 0x7f12_3400_0000;
const VA_BB: u64 = 0x1_0000_0000;
const VA_NONE: u64 = 0x5555_0000_0000;
const VA_Z: u64 = (1 << 30) - 16 * 4096;
const Z_PAGES: usize = 32;

struct Tally {
    pass: u32,
    fail: u32,
}

impl Tally {
    fn check(&mut self, ok: bool, what: core::fmt::Arguments) -> bool {
        *(if ok { &mut self.pass } else { &mut self.fail }) += 1;
        crate::println!("xegfx: {}: {what}", if ok { "PASS" } else { "FAIL" });
        ok
    }
}

fn count(c: &AtomicU64) -> u64 {
    c.load(Ordering::Relaxed)
}

/// User, context switch and error interrupts, and switches to idle.
fn counts() -> [u64; 4] {
    [count(&crate::USER_IRQS), count(&crate::SWITCH_IRQS), count(&crate::ERROR_IRQS), count(&crate::IDLE_EVENTS)]
}

/// A store in the context's address space.
fn store(va: u64, v: u32) -> [u32; 4] {
    [MI_STORE_DWORD_IMM, va as u32, (va >> 32) as u32, v]
}

fn batch(b: &Bo, parts: &[&[u32]]) {
    let mut v: Vec<u32> = parts.concat();
    v.extend_from_slice(&[MI_BATCH_BUFFER_END, MI_NOOP]);
    b.write_all(0, &v);
}

fn resets() -> u32 {
    with(|g| g.resets).unwrap_or(0)
}

pub fn run_all() {
    let mut t = Tally { pass: 0, fail: 0 };
    let Some(m) = with(|g| g.mmio()) else { return };
    let awake = power::Awake::new(&m);
    power::pin(true);
    // The system's clock makes up for the time KMOD LOAD kept interrupts off.
    os::sleep_ms(200);
    if engine(&mut t, &m).is_none() || memory(&mut t, &m).is_none() || threads(&mut t).is_none() {
        crate::println!("xegfx: self-test stopped early");
        dump(&m, "then");
    }
    leaks(&mut t);
    drop(awake);
    power::pin(false);
    sleep(&mut t, &m);
    display(&mut t, &m);
    modes(&mut t, &m);
    let c = counts();
    crate::println!(
        "xegfx: self-test done: {} passed, {} failed; {} interrupts ({} user, {} context switch, {} error, {} other, {} unidentified), {} status entries from the registers",
        t.pass,
        t.fail,
        count(&crate::IRQS),
        c[0],
        c[1],
        c[2],
        count(&crate::OTHER_IRQS),
        count(&crate::BAD_IDENTITIES),
        count(&crate::FROM_REGISTERS)
    );
}

fn engine(t: &mut Tally, m: &Mmio) -> Option<()> {
    let at = with(|g| g.scratch.addr(0))?;
    let scratch = |i: usize| with(|g| g.scratch.dw(i)).unwrap_or(0);
    let addr = |i: usize| at + i as u32 * 4;

    // 1. Workarounds.
    let bad = with(|g| g.not_holding)?;
    t.check(bad == 0, format_args!("GT and engine workarounds read back, {bad} not holding"));
    let list = gen12::context();
    let body: Vec<u32> = list.iter().enumerate().flat_map(|(i, w)| [MI_STORE_REGISTER_MEM, w.reg, addr(i), 0]).collect();
    let r = run(KERNEL_CTX, &body, 500);
    let bad: Vec<(u32, u32)> =
        list.iter().enumerate().filter(|(i, w)| w.reg != gen12::FF_MODE2 && !w.is(scratch(*i))).map(|(i, w)| (w.reg, scratch(i))).collect();
    if !t.check(r.is_ok() && bad.is_empty(), format_args!("context workarounds read back from the context: {r:?}, not holding {bad:x?}")) && r.is_err() {
        return None;
    }

    // 2. Requests one after another.
    const N: u32 = 1000;
    let before = counts();
    let (t0, gpu0) = (os::uptime_ms(), timestamp(m));
    let (mut failed, mut wrong) = (None, 0);
    for i in 0..N {
        let r = run(KERNEL_CTX, &[MI_STORE_DWORD_IMM | MI_USE_GGTT, addr(0x20), 0, 0xa500_0000 | i], 500);
        if r.is_err() {
            failed = Some((i, r));
            break;
        }
        wrong += (scratch(0x20) != 0xa500_0000 | i) as u32;
    }
    let ms = os::uptime_ms() - t0;
    // By a second clock: an interrupt handler that holds the processor of
    // the timer tick shows as a difference.
    let gpu_ms = timestamp(m).wrapping_sub(gpu0) as u64 * 1000 / gen12::timestamp_hz(m).max(1);
    let c = counts();
    let d: [u64; 4] = core::array::from_fn(|i| c[i] - before[i]);
    // (Two may come as one.)
    let heard = d[0] > N as u64 / 2 && d[1] > N as u64 / 2 && d[2] == 0 && ms.abs_diff(gpu_ms) < 10 + gpu_ms / 10;
    if !t.check(
        failed.is_none() && wrong == 0 && heard,
        format_args!("{N} requests in {ms} ms ({gpu_ms} by the GPU's clock), failed {failed:?}, {wrong} wrong; interrupts: {} user, {} context switch; {} times idle", d[0], d[1], d[3]),
    ) && failed.is_some()
    {
        return None;
    }

    // 3. A batch through the global GTT, privileged.
    let b = with(|g| g.alloc(1))??;
    let stamp = |i: usize| [MI_STORE_REGISTER_MEM, RCS + RING_TIMESTAMP, addr(i), 0];
    let mut v = stamp(0x30).to_vec();
    for i in 0..64 {
        v.extend_from_slice(&[MI_STORE_DWORD_IMM | MI_USE_GGTT, addr(0x100 + i), 0, 0x5b00_0000 | i as u32]);
    }
    v.extend_from_slice(&stamp(0x31));
    v.extend_from_slice(&[MI_BATCH_BUFFER_END, MI_NOOP]);
    b.fill(0, &v);
    let start = |a: u32| [MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_BATCH_BUFFER_START, a, 0, MI_ARB_ON_OFF, MI_NOOP];
    let r = run(KERNEL_CTX, &start(b.gtt), 500);
    let wrong = (0..64).filter(|&i| scratch(0x100 + i) != 0x5b00_0000 | i as u32).count();
    let hz = gen12::timestamp_hz(m);
    let ticks = scratch(0x31).wrapping_sub(scratch(0x30)) as u64;
    t.check(
        r.is_ok() && wrong == 0 && hz != 0 && ticks != 0,
        format_args!("a batch of 64 stores: {r:?}, {wrong} wrong, {} ns by the GPU's {hz} Hz timestamp", ticks * 1_000_000_000 / hz.max(1)),
    );

    // 5a. A hang in the kernel's context.
    b.fill(0, &[MI_ARB_CHECK, MI_BATCH_BUFFER_START, b.gtt, 0]);
    let n = resets();
    let t0 = os::uptime_ms();
    let r = run(KERNEL_CTX, &start(b.gtt), 200);
    let ms = os::uptime_ms() - t0;
    let after = run(KERNEL_CTX, &[MI_STORE_DWORD_IMM | MI_USE_GGTT, addr(0x21), 0, 0x600d_0001], 500);
    let bad = with(|g| g.not_holding)?;
    let ok = r == Err(Error::Hang) && resets() == n + 1 && after.is_ok() && scratch(0x21) == 0x600d_0001 && bad == 0;
    let ok = t.check(ok, format_args!("a batch that never ends: {r:?} in {ms} ms, then {after:?} {:#x}, {bad} workarounds lost", scratch(0x21)));
    with(|g| g.release(b));
    ok.then_some(())
}

/// An address space and context with a batch buffer at VA_BB and a page at
/// VA_X.
struct Space {
    vm: Arc<Vm>,
    bb: Arc<Bo>,
    x: Arc<Bo>,
    ctx: u32,
}

impl Space {
    fn new() -> Option<Space> {
        let (vm, bb, x) = (Vm::new()?, Bo::new(4096)?, Bo::new(4096)?);
        vm.bind(VA_BB, bb.page_list(), Cache::Cached).ok()?;
        vm.bind(VA_X, x.page_list(), Cache::Cached).ok()?;
        let ctx = context_create(vm.clone()).ok()?;
        Some(Space { vm, bb, x, ctx })
    }
    fn exec(&self, parts: &[&[u32]], ms: u64) -> Result<(), Error> {
        batch(&self.bb, parts);
        exec(self.ctx, VA_BB, ms)
    }
    fn hang(&self, ms: u64) -> Result<(), Error> {
        self.exec(&[&[MI_ARB_CHECK, MI_BATCH_BUFFER_START | MI_BB_PPGTT, VA_BB as u32, (VA_BB >> 32) as u32]], ms)
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        if let Err(e) = context_destroy(self.ctx) {
            crate::println!("xegfx: FAIL: destroying context {}: {e:?}", self.ctx);
        }
    }
}

fn memory(t: &mut Tally, m: &Mmio) -> Option<()> {
    // A register of the 3D pipeline is each context's own. (GT_MODE bit 10:
    // how binding table pointers are read.)
    const GT_MODE: u32 = 0x7008;
    let at = with(|g| g.scratch.addr(0x40))?;
    let (a, b) = (Space::new()?, Space::new()?);
    let read = [MI_STORE_REGISTER_MEM, GT_MODE, at, 0];
    let mut seen = [0u32; 3];
    let mut r = Ok(());
    for (i, (c, body)) in [(a.ctx, [&[mi_lri(1), GT_MODE, 1 << 26 | 1 << 10][..], &read].concat()), (b.ctx, read.to_vec()), (a.ctx, read.to_vec())].iter().enumerate() {
        r = r.and(run(*c, body, 500));
        seen[i] = with(|g| g.scratch.dw(0x40)).unwrap_or(0) & 1 << 10;
    }
    t.check(r.is_ok() && seen == [0x400, 0, 0x400], format_args!("a register set by one context: {r:?}, there {:#x}, in a new one {:#x}, back in the first {:#x}", seen[0], seen[1], seen[2]));
    drop((a, b));

    // 6a. PAT and MOCS.
    let pat: [u32; 8] = core::array::from_fn(|i| m.r(0x4800 + i as u32 * 4) & 3);
    let bad = (0..64)
        .filter(|&i| {
            let (le, l3) = gen12::mocs(i);
            m.r(0x4000 + i * 4) != le || m.r(LNCFCMOCS + i / 2 * 4) >> (16 * (i % 2)) & 0xffff != l3
        })
        .count();
    t.check(pat == [3, 1, 2, 0, 3, 3, 3, 3] && bad == 0, format_args!("PAT {pat:?}, {bad} of 64 MOCS entries wrong"));

    let (a, b) = (Space::new()?, Space::new()?);
    let z = Bo::new(Z_PAGES * 4096)?;
    let bound = a.vm.bind(VA_Z, z.page_list(), Cache::Cached);
    let over = a.vm.bind(VA_X, b.x.page_list(), Cache::Cached);
    t.check(
        bound.is_ok() && over == Err(mem::VmError::Busy) && a.vm.translate(VA_X) == Some(a.x.phys(0)),
        format_args!("binding: {bound:?}, over something bound: {over:?}, {} page tables", a.vm.table_count()),
    );

    // 6b. A batch in a program's address space, and a stray write.
    let sp = mem::scratch_page();
    let stray = || unsafe { (os::phys::phys_to_virt(sp) as *const u32).read_volatile() };
    a.x.write(0x10, 0);
    let r = a.exec(&[&store(VA_X + 0x10, 0x3a3a_0001), &store(VA_NONE, 0x5c5c_0001)], 500);
    if !t.check(
        r.is_ok() && a.x.read(0x10) == 0x3a3a_0001 && stray() == 0x5c5c_0001,
        format_args!("an unprivileged batch in context {}: {r:?}, {:#x}; its stray write in the scratch page {:#x}", a.ctx, a.x.read(0x10), stray()),
    ) && r.is_err()
    {
        return None;
    }

    // 6c. The same address in another address space.
    let r = b.exec(&[&store(VA_X + 0x10, 0x3b3b_0001)], 500);
    t.check(
        r.is_ok() && b.x.read(0x10) == 0x3b3b_0001 && a.x.read(0x10) == 0x3a3a_0001,
        format_args!("the same address in context {}: {r:?}, {:#x} there, {:#x} in the first", b.ctx, b.x.read(0x10), a.x.read(0x10)),
    );

    // 6d. Across page table, directory and 1 GB boundaries.
    let stores: Vec<u32> = (0..Z_PAGES).flat_map(|i| store(VA_Z + i as u64 * 4096 + 8, 0x2d00_0000 | i as u32)).collect();
    let r = a.exec(&[&stores], 500);
    let wrong = (0..Z_PAGES).filter(|&i| z.read(i as u64 * 4096 + 8) != 0x2d00_0000 | i as u32).count();
    t.check(r.is_ok() && wrong == 0, format_args!("{Z_PAGES} pages across the 1 GB boundary: {r:?}, {wrong} wrong"));

    // 6e. Unbinding: the next request no longer reaches the page.
    let gone = a.vm.unbind(VA_X).is_some();
    a.x.write(0x10, 0x1111_1111);
    let r = a.exec(&[&store(VA_X + 0x10, 0x3a3a_0002)], 500);
    t.check(
        gone && r.is_ok() && a.x.read(0x10) == 0x1111_1111 && a.vm.translate(VA_X).is_none(),
        format_args!("after unbinding: {r:?}, the page has {:#x} (0x11111111 is untouched)", a.x.read(0x10)),
    );

    // 4. The GPU waits for a value that another thread writes; this thread
    // sleeps until the interrupt. Timed by the GPU's clock.
    const ROUNDS: u32 = 20;
    let hz = gen12::timestamp_hz(m).max(1);
    let (mut sum, mut most, mut failed) = (0u64, 0u64, None);
    for i in 1..=ROUNDS {
        let stamp_reg = RCS + RING_TIMESTAMP;
        b.x.write(0x20, 0);
        batch(&b.bb, &[&gen12::semaphore(VA_X + 0x20, i), &[MI_NOOP]]);
        let s = match submit(b.ctx, &crate::bb_start(VA_BB)) {
            Ok(s) => s,
            Err(e) => {
                failed = Some(e);
                break;
            }
        };
        let (x, m) = (b.x.clone(), *m);
        let wrote = Arc::new(AtomicU32::new(0));
        let w = wrote.clone();
        let started = rs2_ddk::thread::spawn("xegfx-release", move || {
            os::sleep_ms(15 + i as u64 % 7);
            w.store(m.r(stamp_reg), Ordering::Release);
            x.write(0x20, i);
        });
        if !started {
            b.x.write(0x20, i);
        }
        if let Err(e) = wait_seqno(b.ctx, s, 500) {
            failed = Some(e);
            break;
        }
        let us = timestamp(&m).wrapping_sub(wrote.load(Ordering::Acquire)) as u64 * 1_000_000 / hz;
        sum += us;
        most = most.max(us);
    }
    let mean = sum / ROUNDS as u64;
    // Without the interrupt a waiter looks every 10 ms: 5 ms on average.
    t.check(failed.is_none() && mean < 1500, format_args!("{ROUNDS} sleeping waits: {failed:?}, awake {mean} us after the GPU was let go on average, {most} at most"));
    if failed.is_some() {
        return None;
    }

    // 5b. A command the engine refuses.
    let c = Space::new()?;
    let n = resets();
    let errors = count(&crate::ERROR_IRQS);
    let t0 = os::uptime_ms();
    let r = c.exec(&[&[0xdead_beef, 0xdead_beef]], 500);
    let ms = os::uptime_ms() - t0;
    t.check(
        r == Err(Error::BadCommand) && resets() == n + 1 && context_banned(c.ctx) == Some(true),
        format_args!("an invalid command: {r:?} in {ms} ms, {} error interrupts, banned {:?}", count(&crate::ERROR_IRQS) - errors, context_banned(c.ctx)),
    );

    // 6f. A program's batch that hangs: banned, the others go on.
    let n = resets();
    let r = b.hang(200);
    let again = b.hang(200);
    let other = a.exec(&[&store(VA_Z + 8, 0x2d00_00ff)], 500);
    let kernel = run(KERNEL_CTX, &[], 500);
    t.check(
        r == Err(Error::Hang) && again == Err(Error::Banned) && resets() == n + 1 && other.is_ok() && z.read(8) == 0x2d00_00ff && kernel.is_ok(),
        format_args!("a program's hang: {r:?}, again {again:?}; another context {other:?} {:#x}, the kernel's {kernel:?}", z.read(8)),
    );
    Some(())
}

/// 7. Four contexts, each with a thread; a fifth hangs the GPU meanwhile.
fn threads(t: &mut Tally) -> Option<()> {
    const THREADS: u32 = 4;
    const EACH: u32 = 250;
    let (right, wrong, ended) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let n = resets();
    let t0 = os::uptime_ms();
    let mut started = 0;
    for k in 0..THREADS {
        let (right, wrong, ended) = (right.clone(), wrong.clone(), ended.clone());
        started += rs2_ddk::thread::spawn("xegfx-test", move || {
            if let Some(s) = Space::new() {
                for i in 0..EACH {
                    let v = k << 16 | i | 0x7000_0000;
                    let r = s.exec(&[&store(VA_X + 0x40, v)], 3000);
                    (if r.is_ok() && s.x.read(0x40) == v { &right } else { &wrong }).fetch_add(1, Ordering::Relaxed);
                }
            }
            ended.fetch_add(1, Ordering::Release);
        }) as u32;
    }
    let bad = Space::new()?;
    let hung = bad.hang(100);
    while ended.load(Ordering::Acquire) < started && os::uptime_ms() - t0 < 20_000 {
        os::sleep_ms(1);
    }
    let ms = os::uptime_ms() - t0;
    let (right, wrong) = (right.load(Ordering::Relaxed), wrong.load(Ordering::Relaxed));
    t.check(
        started == THREADS && right == THREADS * EACH && wrong == 0 && hung == Err(Error::Hang) && resets() == n + 1,
        format_args!(
            "{started} threads at once: {right} requests right, {wrong} wrong in {ms} ms, with a hang of another context ({hung:?}) among them, {} reset(s)",
            resets() - n
        ),
    );
    Some(())
}

/// 8. Contexts made and destroyed leave nothing behind.
fn leaks(t: &mut Tally) {
    const ROUNDS: i64 = 50;
    let pages = || with(|g| g.gtt_free_pages()).unwrap_or(0);
    let (frames, gtt) = (os::phys::free_count() as i64, pages());
    let mut ran = 0;
    for _ in 0..ROUNDS {
        if let Some(s) = Space::new() {
            ran += s.exec(&[&store(VA_X, 1)], 500).is_ok() as i64;
        }
    }
    let lost = frames - os::phys::free_count() as i64;
    let left = with(|g| g.contexts()).unwrap_or(0);
    // (The rest of the system uses memory, too; a round takes about 30.)
    t.check(
        ran == ROUNDS && pages() == gtt && left == 1 && lost < ROUNDS * 4,
        format_args!("{ran} contexts made, used and destroyed: {lost} pages fewer, {} GTT pages lost, {left} context left", gtt as i64 - pages() as i64),
    );
}

/// 9. (The driver's tick only comes once it is registered: called here.)
fn sleep(t: &mut Tally, m: &Mmio) {
    let Some(at) = with(|g| g.scratch.addr(0x50)) else { return };
    let (parks, t0, rc6) = (power::parks(), os::uptime_ms(), power::rc6_ms(m));
    let (mut wrong, mut lost) = (0, 0);
    // What the driver programs, and what the engine was set up with.
    let kept: Vec<(u32, u32)> = {
        let _awake = power::Awake::new(m);
        let wa = gen12::gt(with(|g| g.subslice).unwrap_or(0)).into_iter().chain(gen12::engine()).map(|w| w.reg);
        let run = |from: u32, n: u32| (0..n).map(move |i| from + i * 4);
        let engine = [RING_MODE, RING_HWS_PGA, RING_IMR, gen12::RING_EMR].map(|r| RCS + r);
        wa.chain(run(0x4800, 8)).chain(run(0x4000, 64)).chain(run(LNCFCMOCS, 32)).chain(run(RCS + gen12::NONPRIV, 12)).chain(engine).map(|r| (r, m.r(r))).collect()
    };
    for i in 0..10u32 {
        let t1 = os::uptime_ms();
        while os::uptime_ms() - t1 < 50 {
            os::sleep_ms(2);
            power::tick();
        }
        let r = run(KERNEL_CTX, &[MI_STORE_DWORD_IMM | MI_USE_GGTT, at, 0, 0x51ee_0000 | i], 500);
        wrong += (r.is_err() || with(|g| g.scratch.dw(0x50)) != Some(0x51ee_0000 | i)) as u32;
        let _awake = power::Awake::new(m);
        for &(reg, was) in &kept {
            let v = m.r(reg);
            if v != was {
                if i == 0 {
                    crate::println!("xegfx: register {reg:#x} is {v:#x} after the sleep, {was:#x} before");
                }
                lost += 1;
            }
        }
    }
    let (ms, rc6, parks) = (os::uptime_ms() - t0, power::rc6_ms(m).saturating_sub(rc6), power::parks() - parks);
    t.check(wrong == 0 && lost == 0 && parks >= 10 && rc6 > ms / 2, format_args!("sleep: {rc6} of {ms} ms in RC6, {parks} parks; 10 requests after it, {wrong} wrong, {lost} of {} registers lost", kept.len()));
}

/// 10.
fn display(t: &mut Tally, m: &Mmio) {
    let Some((fb, w, h, stride)) = kms::picture() else { return };
    let show = |x: u32, y: u32, on: bool| kms::Display.move_cursor(x, y, on);
    show(0, 0, false);
    let (f0, t0) = (m.r(kms::FRAMES), os::uptime_ms());
    os::sleep_ms(500);
    let (frames, ms) = (m.r(kms::FRAMES).wrapping_sub(f0) as u64, os::uptime_ms() - t0);
    let still = [kms::checksum(m, 0), kms::checksum(m, 0)];
    t.check(frames > 10 && still[0] == still[1], format_args!("the panel: {} frames a second; a still picture's checksums {still:x?}", frames * 1000 / ms));

    let bytes = stride as usize * h as usize;
    let Some(copy) = Bo::new(bytes) else { return };
    let src = os::phys::phys_to_virt(fb) as *const u32;
    let line = |at: usize| unsafe { core::arch::x86_64::_mm_clflush(os::phys::phys_to_virt(copy.phys(at / 4096)).add(at % 4096)) };
    for p in 0..copy.pages() {
        unsafe {
            let to = os::phys::phys_to_virt(copy.phys(p)) as *mut u32;
            for i in 0..1024 {
                to.add(i).write(src.add(p * 1024 + i).read_volatile());
            }
        }
        for l in (0..4096).step_by(64) {
            line(p * 4096 + l);
        }
        if p % 64 == 0 {
            os::sleep_ms(1);
        }
    }
    let Some(gtt) = with(|g| g.map_scanout(copy.page_list())).flatten() else { return };
    let set = |x: u32, y: u32, v: u32| {
        let at = y as usize * stride as usize + x as usize * 4;
        let was = copy.read(at as u64);
        copy.write(at as u64, v);
        line(at);
        was
    };
    let before = kms::checksum(m, 0);
    let ok = kms::flip(gtt, stride, w, h);
    let flipped = kms::checksum(m, 0);
    let was = set(w / 2, h / 2, 0);
    set(w / 2, h / 2, was ^ 0x0001_0000);
    let other = kms::checksum(m, 0);
    set(w / 2, h / 2, was);
    t.check(ok && flipped == before && other != before, format_args!("a flip to a copy of the picture: {before:#x}, then {flipped:#x}; one pixel changed {other:#x}"));

    // Half of the cursor is transparent. Each channel is off or full: the
    // pipe widens the values between a little differently for a cursor.
    const SIDE: u32 = 48;
    let (x0, y0) = (w / 3, h / 3);
    let image: Vec<u32> = (0..SIDE * SIDE)
        .map(|i| {
            let (x, y) = (i % SIDE, i / SIDE);
            let full = |on: u32, shift: u32| if on & 1 != 0 { 0xff << shift } else { 0 };
            if x < y { 0xff00_0000 | full(x / 3, 16) | full(y / 5, 8) | full((x + y) / 7, 0) } else { 0 }
        })
        .collect();
    let shown = kms::Display.define_cursor(SIDE, SIDE, 3, 5, &image);
    show(x0 + 3, y0 + 5, true);
    let hard = kms::checksum(m, 0);
    show(0, 0, false);
    for (i, &v) in image.iter().enumerate().filter(|(_, v)| **v != 0) {
        set(x0 + i as u32 % SIDE, y0 + i as u32 / SIDE, v & 0xff_ffff);
    }
    let soft = kms::checksum(m, 0);
    for i in 0..SIDE * SIDE {
        let (x, y) = (x0 + i % SIDE, y0 + i / SIDE);
        set(x, y, unsafe { src.add((y * stride / 4 + x) as usize).read_volatile() });
    }
    t.check(shown && hard == soft && hard != before, format_args!("the cursor: {hard:#x}, the same pixels drawn {soft:#x}, without {before:#x}"));

    let t0 = os::uptime_ms();
    let mut flips = 0;
    for _ in 0..60 {
        flips += kms::flip(gtt, stride, w, h) as u32;
        kms::wait_frames(m, 0, 1);
    }
    let ms = os::uptime_ms() - t0;
    let back = kms::release(gtt, bytes as u64);
    with(|g| g.unmap_scanout(gtt));
    let end = kms::checksum(m, 0);
    let under = kms::underruns(m, 0);
    // PM may have drawn meanwhile (a clock): then the checksum has to differ.
    let drawn = end != before
        && (0..copy.pages()).any(|p| unsafe {
            let to = os::phys::phys_to_virt(copy.phys(p)) as *const u32;
            (0..1024).any(|i| to.add(i).read() != src.add(p * 1024 + i).read_volatile())
        });
    t.check(back && flips == 60 && (end == before || drawn) && under == 0, format_args!("60 flips in {ms} ms, the framebuffer back: {end:#x}{}; underruns {under:#x}", if drawn { " (PM drew meanwhile)" } else { "" }));
}

/// 11.
fn modes(t: &mut Tally, m: &Mmio) {
    use rs2_ddk::display::Display as _;
    let Some((_, w, h, _)) = kms::picture() else { return };
    let fill = |fb: &rs2_ddk::Framebuffer, from: u32, f: &dyn Fn(u32, u32) -> u32| {
        let px = os::phys::phys_to_virt(fb.base) as *mut u32;
        for y in from..fb.height {
            for x in 0..fb.width {
                unsafe { px.add((y * fb.stride + x) as usize).write_volatile(f(x, y - from)) };
            }
        }
        // Out of the processor's write buffers.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    };
    const GREY: u32 = 0x40_4040;
    let list = kms::Display.modes();
    let Some(fb) = kms::set_mode(w, h, false) else { return };
    fill(&fb, 0, &|_, _| GREY);
    let full = kms::checksum(m, 0);
    let mut wrong = Vec::new();
    for &(mw, mh) in list.iter().filter(|s| s.0 < w && s.0 * h == s.1 * w) {
        let sum = kms::set_mode(mw, mh, true).map(|fb| {
            fill(&fb, 0, &|_, _| GREY);
            kms::checksum(m, 0)
        });
        if sum != Some(full) {
            wrong.push((mw, mh, sum));
        }
    }
    let under = kms::underruns(m, 0);
    t.check(wrong.is_empty() && under == 0, format_args!("resolutions {list:?}: one colour at the panel's own {full:#x}, different at {wrong:x?}; underruns {under:#x}"));

    let Some(&(_, tall)) = list.iter().find(|s| s.0 == w && s.1 > h) else {
        kms::set_mode(w, h, true);
        return;
    };
    let Some(fb) = kms::set_mode(w, tall, false).or_else(|| { t.check(false, format_args!("the lower screen does not light")); None }) else { return };
    let upper = kms::checksum(m, 0);
    let bars = |x: u32, y: u32| if x < 2 || y < 2 || x >= w - 2 || y >= tall - h - 2 { 0xff_ffff } else { 0x30 << (8 * (2 - x * 3 / w)) };
    crate::lower::test(&mut |on| fill(&fb, h, &|x, y| if on { bars(x, y) } else { 0 }), &mut |ok, what| {
        t.check(ok, what);
    });
    // The cursor half on each screen, and the same pixels drawn.
    let sums = || [kms::checksum(m, 0), kms::checksum(m, 1)];
    let none = sums();
    kms::Display.define_cursor(32, 32, 0, 0, &[0xffff_ff00; 32 * 32]);
    kms::Display.move_cursor(700, h - 16, true);
    let hard = sums();
    kms::Display.move_cursor(0, 0, false);
    let px = os::phys::phys_to_virt(fb.base) as *mut u32;
    for i in 0..32 * 32 {
        unsafe { px.add(((h - 16 + i / 32) * fb.stride + 700 + i % 32) as usize).write_volatile(0xff_ff00) };
    }
    let soft = sums();
    t.check(upper == full && hard == soft && hard[0] != none[0] && hard[1] != none[1], format_args!("the cursor across both: {hard:x?}, drawn {soft:x?}, without {none:x?}"));
    // And off and on again, at a smaller size.
    let small = list.iter().find(|s| s.0 == w / 2 && s.1 * 2 == tall).and_then(|s| kms::set_mode(s.0, s.1, true));
    let part = small.as_ref().map(|fb| {
        fill(fb, 0, &|_, _| GREY);
        sums()
    });
    let back = kms::set_mode(w, h, true).is_some() && crate::lower::pipes() == 1;
    let again = kms::set_mode(w, tall, true).map(|fb| {
        fill(&fb, 0, &|_, _| GREY);
        sums()
    });
    let under = (kms::underruns(m, 0), kms::underruns(m, 1));
    kms::set_mode(w, h, true);
    t.check(back && part.is_some() && part == again && under == (0, 0), format_args!("both at half the size {part:x?}, at their own {again:x?}; underruns {under:x?}"));
}

/// `/SHOW`: colour bars on the lower screen, for a person to look at, until
/// another resolution is set or the driver goes; the upper screen keeps its
/// picture.
pub fn show() {
    let Some((_, w, h, _)) = kms::picture() else { return };
    let Some(&(_, tall)) = kms::Display.modes().iter().find(|s| s.0 == w && s.1 > h) else {
        println!("xegfx: no lower screen to show anything on");
        return;
    };
    let Some(fb) = kms::set_mode(w, tall, false) else {
        println!("xegfx: the lower screen does not start");
        return;
    };
    const BARS: [u32; 8] = [0xff_ffff, 0xff_ff00, 0x00_ffff, 0x00_ff00, 0xff_00ff, 0xff_0000, 0x00_00ff, 0x40_4040];
    let px = os::phys::phys_to_virt(fb.base) as *mut u32;
    for y in h..tall {
        for x in 0..w {
            unsafe { px.add((y * fb.stride + x) as usize).write_volatile(BARS[(x * 8 / w) as usize]) };
        }
    }
    println!("xegfx: colour bars on the lower screen");
}

/// `/STRESS`: after [`show`], the lower screen is watched while nothing
/// moves, with a cursor standing on it, and with one that moves; the log
/// has the moment its data runs out or its panel goes.
pub fn stress() {
    let (Some((_, w, tall, _)), Some(m)) = (kms::picture(), crate::regs()) else { return };
    let Some(h) = rs2_ddk::display::Display::main_rows(&kms::Display) else { return };
    let white = alloc::vec![0xffff_ffffu32; 200 * 200];
    kms::Display.define_cursor(32, 32, 0, 0, &white);
    for (name, seconds) in [("nothing", 2), ("a still cursor", 2), ("a moving cursor", 10), ("one across both", 10), ("one over the edges", 8), ("one that jumps between them", 6), ("one of changing shape", 6)] {
        (kms::underruns(&m, 0), kms::underruns(&m, 1));
        let (t0, f0) = (os::uptime_ms(), m.r(kms::FRAMES + 0x1000));
        let (mut ran_dry, mut gone, mut n, mut times) = (None, None, 0u32, 0);
        while os::uptime_ms() - t0 < seconds * 1000 && !rs2_ddk::thread::stopping() {
            let at = os::uptime_ms() - t0;
            n += 1;
            match name {
                "nothing" => kms::Display.move_cursor(0, 0, false),
                "a still cursor" => kms::Display.move_cursor(w / 2, h + 300, true),
                "a moving cursor" => kms::Display.move_cursor(n * 7 % (w - 32), h + n * 3 % (tall - h - 32), true),
                "one that jumps between them" => {
                    kms::Display.move_cursor(n * 7 % (w - 32), if n % 2 == 0 { h + n * 3 % (tall - h - 32) } else { n * 3 % h }, true)
                }
                "one of changing shape" => {
                    let side = [32, 48, 100, 200][(n / 8 % 4) as usize];
                    if n % 8 == 0 {
                        kms::Display.define_cursor(side, side, side / 2, side / 2, &white);
                    }
                    kms::Display.move_cursor(n * 7 % (w - 32), h - 200 + n * 3 % 600, true)
                }
                "one across both" => kms::Display.move_cursor(n * 7 % (w - 32), h - 200 + n % 400, true),
                _ => kms::Display.move_cursor(w - 100 + n % 100, tall - 1 - n / 100 % 80, true),
            }
            let under = (kms::underruns(&m, 0), kms::underruns(&m, 1));
            times += (under != (0, 0)) as u32;
            if under != (0, 0) && ran_dry.is_none() {
                ran_dry = Some((at, under));
            }
            if !crate::lower::plugged(&m) && gone.is_none() {
                gone = Some(at);
            }
            os::sleep_ms(1);
        }
        let frames = m.r(kms::FRAMES + 0x1000).wrapping_sub(f0) as u64 * 1000 / (os::uptime_ms() - t0).max(1);
        println!("xegfx: stress: {name}: {n} moves, {frames} frames a second; out of data {times} times, first {ran_dry:x?}, panel gone at {gone:?} ms; link {:x?}", crate::lower::state());
        if gone.is_some() {
            return;
        }
    }
    kms::Display.move_cursor(0, 0, false);
    println!("xegfx: stress: done");
}
