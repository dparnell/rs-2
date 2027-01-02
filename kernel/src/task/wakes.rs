//! Who wakes an idle system: interrupts by vector on the boot CPU, and how
//! often each thread was given a CPU and had its wait run out. For the word
//! `IDLE` of ACPITRY.KMD (`cpupower::idle_report`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// By a thread's id, modulo this.
const N: usize = 1024;
static RUNS: [AtomicU32; N] = [const { AtomicU32::new(0) }; N];
static DUE: [AtomicU32; N] = [const { AtomicU32::new(0) }; N];
static VECTORS: [AtomicU32; 256] = [const { AtomicU32::new(0) }; 256];

pub fn ran(id: u32) {
    RUNS[id as usize % N].fetch_add(1, Relaxed);
}

pub fn was_due(id: u32) {
    DUE[id as usize % N].fetch_add(1, Relaxed);
}

pub fn interrupt(vector: u64) {
    VECTORS[vector as usize & 0xff].fetch_add(1, Relaxed);
}

pub struct Counts([Vec<u32>; 3]);

pub fn counts() -> Counts {
    let all = |v: &[AtomicU32]| v.iter().map(|x| x.load(Relaxed)).collect();
    Counts([all(&RUNS), all(&DUE), all(&VECTORS)])
}

/// What happened since `then`, `ms` ago, a second.
pub fn report(then: &Counts, ms: u32) {
    let now = counts();
    let rate = |k: usize, i: usize| (now.0[k][i].wrapping_sub(then.0[k][i]) as u64 * 1000 / ms.max(1) as u64) as u32;
    let mut s = String::new();
    for v in 32..256 {
        if rate(2, v) != 0 {
            s += &format!(" {v:#x}:{}", rate(2, v));
        }
    }
    crate::println!("wakes: interrupts/s on CPU 0:{s}");
    let mut who: Vec<(u32, u32, String)> = Vec::new();
    let mut add = |id: u32, name: String| {
        let i = id as usize % N;
        if rate(0, i) != 0 {
            who.push((rate(0, i), rate(1, i), name));
        }
    };
    for p in super::process::try_all().unwrap_or_default() {
        let Some(threads) = p.threads.try_lock().map(|g| g.clone()) else { continue };
        let exe = p.exe();
        let name = exe.name.rsplit('\\').next().unwrap_or("");
        for t in threads {
            add(t.id, format!("{name} ({}:{})", p.pid, t.tid));
        }
    }
    for t in super::kthread::try_all().unwrap_or_default() {
        add(t.id, String::from(t.kname));
    }
    who.sort_by(|a, b| b.0.cmp(&a.0));
    for (runs, due, name) in who.iter().take(14) {
        crate::println!("wakes: {runs}/s, {due} by the clock: {name}");
    }
}
