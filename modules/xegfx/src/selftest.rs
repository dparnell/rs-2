//! `/START`: requests on the render engine, each step only if the one
//! before worked.

use crate::mem::{Bo, Cache};
use crate::regs::*;
use crate::{clock, dump, os, set_clock, Error, Gpu};

const VA: u64 = 0x7f12_3400_0000;

fn result(name: &str, ok: bool, what: core::fmt::Arguments) -> bool {
    println!("xegfx: {}: {name}: {what}", if ok { "PASS" } else { "FAIL" });
    ok
}

/// A batch in the context's address space, run without privileges.
fn batch(va: u64) -> [u32; 4] {
    [MI_BATCH_BUFFER_START | MI_BB_PPGTT, va as u32, (va >> 32) as u32, MI_NOOP]
}

pub fn run(g: &mut Gpu) {
    if steps(g).is_none() {
        println!("xegfx: self-test stopped");
    }
}

fn steps(g: &mut Gpu) -> Option<()> {
    let Some(kernel) = g.new_ctx() else {
        println!("xegfx: no memory for a context");
        return None;
    };
    // 1. Nothing but the sequence number.
    let r = g.run(kernel, &[], 500);
    println!("xegfx: {}", g.describe(kernel));
    if !result("an empty request", r.is_ok(), format_args!("{r:?}")) {
        dump(&g.m, "after it");
        return None;
    }
    // 2. A value through the global GTT.
    g.scratch.set(0, 0);
    let at = g.scratch.addr(0);
    let r = g.run(kernel, &[MI_STORE_DWORD_IMM | MI_USE_GGTT, at, 0, 0x1234_5678], 500);
    let got = g.scratch.dw(0);
    if !result("store through the global GTT", r.is_ok() && got == 0x1234_5678, format_args!("{r:?}, {got:#x}")) {
        dump(&g.m, "after it");
        return None;
    }
    // 3. A batch in an address space of its own.
    let own = g.new_ctx()?;
    let (code, data) = (Bo::new(4096)?, Bo::new(4096)?);
    let vm = g.ctxs[own].vm.clone();
    vm.bind(VA, code.page_list(), Cache::Cached).ok()?;
    vm.bind(VA + 0x10_0000, data.page_list(), Cache::Cached).ok()?;
    let to = VA + 0x10_0000;
    code.write_all(0, &[MI_STORE_DWORD_IMM, to as u32, (to >> 32) as u32, 0xcafe_f00d, MI_BATCH_BUFFER_END, 0]);
    let r = g.run(own, &batch(VA), 500);
    let got = data.read(0);
    if !result("batch in its own address space", r.is_ok() && got == 0xcafe_f00d, format_args!("{r:?}, {got:#x}")) {
        dump(&g.m, "after it");
        return None;
    }
    // 4. Many, switching between the two contexts, at both clocks.
    for high in [false, true] {
        set_clock(&g.m, high);
        os::sleep_ms(20);
        let t0 = os::rdtsc();
        let mut bad = None;
        let mut fastest = 0;
        for i in 0..1000u32 {
            let r = if i % 2 == 0 { g.run(own, &batch(VA), 500) } else { g.run(kernel, &[], 500) };
            if let Err(e) = r {
                bad = Some((i, e));
                break;
            }
            fastest = fastest.max(clock(&g.m).0);
        }
        let us = os::rdtsc().wrapping_sub(t0) * 1000 / os::tsc_per_ms().max(1);
        let asked = clock(&g.m).1;
        let n = g.from_registers;
        let what = format_args!("{bad:?}, {us} us, at up to {fastest} MHz ({asked} asked); {n} status entries from the registers so far");
        if !result("1000 requests, two contexts in turn", bad.is_none(), what) {
            dump(&g.m, "after it");
            return None;
        }
    }
    // 5. A batch that never ends, a reset, and work after it.
    code.write_all(0x100, &[MI_ARB_CHECK, MI_BATCH_BUFFER_START | MI_BB_PPGTT, (VA + 0x100) as u32, (VA >> 32) as u32]);
    let r = g.run(own, &batch(VA + 0x100), 100);
    let hung = r == Err(Error::Timeout);
    let reset = g.reset_engine();
    data.write(0, 0);
    let (a, b) = (g.run(kernel, &[], 500), g.run(own, &batch(VA), 500));
    let got = data.read(0);
    let ok = hung && reset && a.is_ok() && b.is_ok() && got == 0xcafe_f00d;
    if !result("a hang, a reset and work after it", ok, format_args!("hung {hung}, reset {reset}, then {a:?} {b:?} {got:#x}")) {
        dump(&g.m, "after it");
        return None;
    }
    println!("xegfx: self-test done; {} reset(s)", g.resets);
    Some(())
}
