//! `igfxtest`: exercise the render engine once interrupts are up, and
//! log each check as PASS or FAIL (one Surface boot covers them all).
//!
//! 1. workarounds: the GT and engine lists read back through MMIO, the
//!    context list through MI_STORE_REGISTER_MEM from the context;
//! 2. 200 requests one after another, each storing a value, completed
//!    by interrupt;
//! 3. a batch buffer of 64 stores between two timestamp reads;
//! 4. a hang: a batch that jumps to itself; the wait times out, the
//!    engine is reset, and a request after that works;
//! 5. memory for programs (mem.rs): the PAT and MOCS tables, batches run
//!    unprivileged from contexts with their own address spaces, stray
//!    writes landing in the scratch page, two address spaces kept apart,
//!    a buffer across page table boundaries, unbinding, a program's
//!    context that hangs banned, and everything given back.

use core::sync::atomic::Ordering;

use super::regs::*;
use super::mem::{self, Bo, Cache, Vm};
use super::{wa, Error};

struct Tally {
    pass: u32,
    fail: u32,
}

impl Tally {
    fn check(&mut self, ok: bool, what: core::fmt::Arguments) {
        if ok {
            self.pass += 1;
        } else {
            self.fail += 1;
        }
        crate::println!("igfx: {}: {what}", if ok { "PASS" } else { "FAIL" });
    }
}

fn counts() -> (u64, u64, u64, u64) {
    (
        super::USER_IRQS.load(Ordering::Relaxed),
        super::SWITCH_IRQS.load(Ordering::Relaxed),
        super::ERROR_IRQS.load(Ordering::Relaxed),
        super::IDLE_EVENTS.load(Ordering::Relaxed),
    )
}

pub fn run() {
    for _ in 0..300 {
        if crate::msi::live() {
            break;
        }
        crate::task::sched::sleep_ms(100);
    }
    crate::task::sched::sleep_ms(2000);
    super::poll_interrupt();
    crate::println!("igfx: self-test (interrupts {})", if crate::msi::live() { "live" } else { "not live" });
    let mut t = Tally { pass: 0, fail: 0 };
    let Some((m, part, scratch_gtt)) = super::with(|g| (g.mmio(), g.part, g.scratch.gtt)) else {
        crate::println!("igfx: no GPU");
        return;
    };
    let _fw = super::FwGuard::new(&m);
    let scratch = |i: usize| super::with(|g| g.scratch.dw(i)).unwrap_or(0);
    let s_addr = |i: usize| scratch_gtt + (i * 4) as u32;

    // 1. Workarounds.
    let mut bad = alloc::string::String::new();
    let mut n = 0;
    for w in wa::gt(&part).iter().chain(wa::engine().iter()) {
        n += 1;
        let v = m.r(w.reg);
        if !w.holds(v) {
            use core::fmt::Write;
            let _ = write!(bad, " {:#x}={:#x}", w.reg, v);
        }
    }
    t.check(bad.is_empty(), format_args!("{n} GT and engine workarounds read back{}", if bad.is_empty() { "" } else { " except" }));
    if !bad.is_empty() {
        crate::println!("igfx:   not holding:{bad}");
    }
    let ctx = wa::context(&part);
    let mut body = alloc::vec::Vec::new();
    for (i, w) in ctx.iter().enumerate() {
        body.extend_from_slice(&[MI_STORE_REGISTER_MEM, w.reg, s_addr(0x100 + i), 0]);
    }
    match super::run(&body, 1000) {
        Ok(_) => {
            let mut bad = alloc::string::String::new();
            for (i, w) in ctx.iter().enumerate() {
                let v = scratch(0x100 + i);
                if !w.holds(v) {
                    use core::fmt::Write;
                    let _ = write!(bad, " {:#x}={:#x}", w.reg, v);
                }
            }
            t.check(bad.is_empty(), format_args!("{} context workarounds read back from the context", ctx.len()));
            if !bad.is_empty() {
                crate::println!("igfx:   not holding:{bad}");
            }
        }
        Err(e) => t.check(false, format_args!("reading the context workarounds: {e}")),
    }

    // 2. Requests one after another.
    let before = counts();
    let t0 = crate::irq::uptime_ms();
    let mut failed = None;
    const N: usize = 200;
    for i in 0..N {
        let v = 0xa500_0000 | i as u32;
        if let Err(e) = super::run(&[MI_STORE_DWORD_IMM | MI_USE_GGTT, s_addr(0x200 + i), 0, v], 1000) {
            failed = Some((i, e));
            break;
        }
    }
    let ms = crate::irq::uptime_ms() - t0;
    let after = counts();
    let wrong = (0..N).filter(|&i| scratch(0x200 + i) != 0xa500_0000 | i as u32).count();
    t.check(
        failed.is_none() && wrong == 0,
        format_args!(
            "{N} requests in {ms} ms ({} wrong{}); interrupts: {} user, {} context switch, {} idle, {} error; MSI {}",
            wrong,
            match failed {
                Some((i, e)) => alloc::format!(", request {i}: {e}"),
                None => alloc::string::String::new(),
            },
            after.0 - before.0,
            after.1 - before.1,
            after.3 - before.3,
            after.2 - before.2,
            crate::msi::count(super::msi_vector())
        ),
    );

    // 3. A batch buffer.
    let Some(batch) = super::with(|g| g.alloc(1)).flatten() else {
        crate::println!("igfx: no memory for a batch");
        return;
    };
    let mut b = alloc::vec::Vec::new();
    b.extend_from_slice(&[MI_STORE_REGISTER_MEM, RCS + RING_TIMESTAMP, s_addr(0x180), 0]);
    for i in 0..64 {
        b.extend_from_slice(&[MI_STORE_DWORD_IMM | MI_USE_GGTT, s_addr(0x300 + i), 0, 0x5b00_0000 | i as u32]);
    }
    b.extend_from_slice(&[MI_STORE_REGISTER_MEM, RCS + RING_TIMESTAMP, s_addr(0x181), 0]);
    b.extend_from_slice(&[MI_BATCH_BUFFER_END, MI_NOOP]);
    batch.fill(0, &b);
    let start = [MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_BATCH_BUFFER_START, batch.gtt, 0, MI_ARB_ON_OFF, MI_NOOP];
    let r = super::run(&start, 1000);
    let wrong = (0..64).filter(|&i| scratch(0x300 + i) != 0x5b00_0000 | i as u32).count();
    let ticks = scratch(0x181).wrapping_sub(scratch(0x180)) as u64;
    t.check(
        r.is_ok() && wrong == 0,
        format_args!(
            "batch buffer of 64 stores: {} ({} wrong), {} timestamp ticks ({} us)",
            match r {
                Ok(_) => "ran",
                Err(Error::Hang) => "hung",
                Err(_) => "not run",
            },
            wrong,
            ticks,
            ticks * 1_000_000 / TIMESTAMP_HZ
        ),
    );

    // 4. A hang and the reset.
    let Some(spin) = super::with(|g| g.alloc(1)).flatten() else {
        crate::println!("igfx: no memory for a batch");
        return;
    };
    spin.fill(0, &[MI_ARB_CHECK, MI_BATCH_BUFFER_START, spin.gtt, 0]);
    let resets = super::with(|g| g.resets).unwrap_or(0);
    let t0 = crate::irq::uptime_ms();
    let r = super::run(&[MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_BATCH_BUFFER_START, spin.gtt, 0, MI_ARB_ON_OFF, MI_NOOP], 500);
    let ms = crate::irq::uptime_ms() - t0;
    let resets_now = super::with(|g| g.resets).unwrap_or(0);
    t.check(
        r == Err(Error::Hang) && resets_now == resets + 1,
        format_args!("a spinning batch is caught and the engine reset ({:?}, {} ms, resets {})", r, ms, resets_now),
    );
    let r = super::run(&[MI_STORE_DWORD_IMM | MI_USE_GGTT, s_addr(0x3f0), 0, 0x600d_0001], 1000);
    t.check(
        r.is_ok() && scratch(0x3f0) == 0x600d_0001,
        format_args!("a request after the reset: {:?}, value {:#x}", r, scratch(0x3f0)),
    );
    let mut bad = 0;
    for w in wa::engine() {
        if !w.holds(m.r(w.reg)) {
            bad += 1;
        }
    }
    t.check(bad == 0, format_args!("engine workarounds after the reset ({bad} not holding)"));
    memory(&mut t, &m);
    super::dump(&m, "at the end");
    let c = counts();
    crate::println!(
        "igfx: self-test done: {} passed, {} failed (interrupts: {} user, {} context switch, {} error)",
        t.pass,
        t.fail,
        c.0,
        c.1,
        c.2
    );
}

/// A PPGTT MI_STORE_DWORD_IMM.
fn store(va: u64, v: u32) -> [u32; 4] {
    [MI_STORE_DWORD_IMM, va as u32, (va >> 32) as u32, v]
}

fn memory(t: &mut Tally, m: &super::Mmio) {
    // 5a. PAT and MOCS.
    let pat = (m.r(PRIVATE_PAT_HI) as u64) << 32 | m.r(PRIVATE_PAT_LO) as u64;
    let mut bad = 0;
    for i in 0..mem::MOCS_ENTRIES {
        let (le, l3) = mem::mocs_entry(i);
        if m.r(GFX_MOCS + i * 4) != le {
            bad += 1;
        }
        let half = (m.r(LNCFCMOCS + (i / 2) * 4) >> (16 * (i % 2))) as u16;
        if half != l3 {
            bad += 1;
        }
    }
    t.check(
        pat == mem::pat_value() && bad == 0,
        format_args!(
            "private PAT {:#x} (want {:#x}); MOCS {:#x} {:#x} {:#x}, L3 {:#x}; {bad} MOCS entries wrong",
            pat,
            mem::pat_value(),
            m.r(GFX_MOCS),
            m.r(GFX_MOCS + 4),
            m.r(GFX_MOCS + 8),
            m.r(LNCFCMOCS)
        ),
    );

    const VA_X: u64 = 0x7f12_3400_0000;
    const VA_BB: u64 = 0x1_0000_0000;
    const VA_NONE: u64 = 0x5555_0000_0000;
    const VA_Z: u64 = (1 << 30) - 16 * 4096;
    const Z_PAGES: usize = 32;
    let frames0 = crate::mm::phys::free_count();
    let gtt0 = super::with(|g| g.gtt_free_pages()).unwrap_or(0);
    {
        let (Some(vm_a), Some(vm_b), Some(x), Some(y), Some(z), Some(bb_a), Some(bb_b)) = (
            Vm::new(),
            Vm::new(),
            Bo::new(4096),
            Bo::new(4096),
            Bo::new(Z_PAGES * 4096),
            Bo::new(4096),
            Bo::new(4096),
        ) else {
            t.check(false, format_args!("memory for the address space tests"));
            return;
        };
        let bound = vm_a.bind(VA_X, &x, Cache::Cached).and(vm_a.bind(VA_BB, &bb_a, Cache::Cached)).and(vm_a.bind(VA_Z, &z, Cache::Cached));
        let bound = bound.and(vm_b.bind(VA_X, &y, Cache::Cached)).and(vm_b.bind(VA_BB, &bb_b, Cache::Cached));
        let overlap = vm_a.bind(VA_X, &y, Cache::Cached);
        t.check(
            bound.is_ok() && overlap == Err(mem::VmError::Busy) && vm_a.translate(VA_X) == Some(x.phys(0)),
            format_args!("binding: {:?}, a second binding over the first: {:?}, {} page tables", bound, overlap, vm_a.table_count()),
        );
        let (ctx_a, ctx_b) = match (super::context_create(vm_a.clone()), super::context_create(vm_b.clone())) {
            (Ok(a), Ok(b)) => (a, b),
            (a, b) => {
                t.check(false, format_args!("creating contexts: {:?} {:?}", a, b));
                return;
            }
        };

        // 5b. A batch in a program's address space.
        x.write(0x10, 0x1111_1111);
        let sp = mem::scratch_page();
        let scratch_dw = || unsafe { (crate::mm::phys::phys_to_virt(sp) as *const u32).read_volatile() };
        let mut b = alloc::vec::Vec::new();
        b.extend_from_slice(&store(VA_X + 0x10, 0x3a3a_0001));
        b.extend_from_slice(&store(VA_NONE, 0x5c5c_0001));
        b.extend_from_slice(&[MI_BATCH_BUFFER_END, MI_NOOP]);
        bb_a.write_all(0, &b);
        let t0 = crate::irq::uptime_ms();
        let r = super::exec(ctx_a, VA_BB, 1000);
        let us = crate::irq::uptime_ms() - t0;
        t.check(
            r.is_ok() && x.read(0x10) == 0x3a3a_0001 && scratch_dw() == 0x5c5c_0001,
            format_args!(
                "an unprivileged batch in context {ctx_a}'s address space: {:?} in {us} ms, value {:#x}, stray write in the scratch page {:#x}",
                r,
                x.read(0x10),
                scratch_dw()
            ),
        );

        // 5c. The same address in another address space.
        bb_b.write_all(0, &[MI_STORE_DWORD_IMM, (VA_X + 0x10) as u32, (VA_X >> 32) as u32, 0x3b3b_0001, MI_BATCH_BUFFER_END, MI_NOOP]);
        let r = super::exec(ctx_b, VA_BB, 1000);
        t.check(
            r.is_ok() && y.read(0x10) == 0x3b3b_0001 && x.read(0x10) == 0x3a3a_0001,
            format_args!("the same address in context {ctx_b}'s address space: {:?}, there {:#x}, in the first {:#x}", r, y.read(0x10), x.read(0x10)),
        );

        // 5d. A buffer across page table, directory and 1 GB boundaries.
        let mut b = alloc::vec::Vec::new();
        for i in 0..Z_PAGES {
            b.extend_from_slice(&store(VA_Z + i as u64 * 4096 + 8, 0x2d00_0000 | i as u32));
        }
        b.extend_from_slice(&[MI_BATCH_BUFFER_END, MI_NOOP]);
        bb_a.write_all(0, &b);
        let r = super::exec(ctx_a, VA_BB, 1000);
        let wrong = (0..Z_PAGES).filter(|&i| z.read(i as u64 * 4096 + 8) != 0x2d00_0000 | i as u32).count();
        let walk = (0..Z_PAGES).filter(|&i| vm_a.translate(VA_Z + i as u64 * 4096) != Some(z.phys(i))).count();
        t.check(
            r.is_ok() && wrong == 0 && walk == 0,
            format_args!("{Z_PAGES} pages from {:#x} across the 1 GB boundary: {:?}, {wrong} wrong, {walk} mistranslated", VA_Z, r),
        );

        // 5e. Unbinding: the next request no longer reaches the buffer.
        let gone = vm_a.unbind(VA_X).is_some();
        x.write(0x10, 0x1111_1111);
        let mut b = alloc::vec::Vec::new();
        b.extend_from_slice(&store(VA_X + 0x10, 0x3a3a_0002));
        b.extend_from_slice(&[MI_BATCH_BUFFER_END, MI_NOOP]);
        bb_a.write_all(0, &b);
        let r = super::exec(ctx_a, VA_BB, 1000);
        t.check(
            gone && r.is_ok() && x.read(0x10) == 0x1111_1111 && vm_a.translate(VA_X).is_none(),
            format_args!("after unbinding: {:?}, buffer {:#x} (untouched is 0x11111111)", r, x.read(0x10)),
        );

        // 5f. A program's batch that hangs: its context is banned, the
        // others go on.
        bb_b.write_all(0, &[MI_ARB_CHECK, MI_BATCH_BUFFER_START | MI_BB_PPGTT, VA_BB as u32, (VA_BB >> 32) as u32]);
        let resets = super::with(|g| g.resets).unwrap_or(0);
        let r = super::exec(ctx_b, VA_BB, 500);
        let again = super::exec(ctx_b, VA_BB, 500);
        let resets_now = super::with(|g| g.resets).unwrap_or(0);
        bb_a.write_all(0, &[MI_STORE_DWORD_IMM, (VA_Z + 8) as u32, (VA_Z >> 32) as u32, 0x2d00_00ff, MI_BATCH_BUFFER_END, MI_NOOP]);
        let other = super::exec(ctx_a, VA_BB, 1000);
        let kernel = super::run(&[MI_STORE_DWORD_IMM | MI_USE_GGTT, super::with(|g| g.scratch.addr(0x3f1)).unwrap_or(0), 0, 0x600d_0002], 1000);
        t.check(
            r == Err(Error::Hang)
                && again == Err(Error::Banned)
                && super::context_banned(ctx_b) == Some(true)
                && resets_now == resets + 1
                && other.is_ok()
                && z.read(8) == 0x2d00_00ff
                && kernel.is_ok(),
            format_args!(
                "a program's hanging batch: {:?}, then {:?}; resets {}; another context {:?} ({:#x}), the kernel's {:?}",
                r,
                again,
                resets_now,
                other,
                z.read(8),
                kernel
            ),
        );

        let d = (super::context_destroy(ctx_a), super::context_destroy(ctx_b));
        t.check(d == (Ok(()), Ok(())), format_args!("destroying the contexts: {:?}", d));
    }
    let frames = crate::mm::phys::free_count() as i64 - frames0 as i64;
    let gtt = super::with(|g| (g.gtt_free_pages(), g.contexts())).unwrap_or((0, 0));
    t.check(
        frames.abs() < 8 && gtt.0 == gtt0 && gtt.1 == 1,
        format_args!("everything given back: {frames:+} frames, {:+} GTT pages, {} contexts left", gtt.0 as i64 - gtt0 as i64, gtt.1),
    );
}
