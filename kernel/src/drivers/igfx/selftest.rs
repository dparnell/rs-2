//! `igfxtest`: exercise the render engine once interrupts are up, and
//! log each check as PASS or FAIL (one Surface boot covers them all).
//!
//! 1. workarounds: the GT and engine lists read back through MMIO, the
//!    context list through MI_STORE_REGISTER_MEM from the context;
//! 2. 200 requests one after another, each storing a value, completed
//!    by interrupt;
//! 3. a batch buffer of 64 stores between two timestamp reads;
//! 4. a hang: a batch that jumps to itself; the wait times out, the
//!    engine is reset, and a request after that works.

use core::sync::atomic::Ordering;

use super::regs::*;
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
