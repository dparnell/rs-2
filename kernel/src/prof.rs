//! A sampling profiler: with `profile=NAME` on the command line, every
//! timer interrupt on every processor that finds a thread of a process
//! whose executable is NAME running records where it was (user code, or
//! the kernel and the user code that called it). When such a process
//! ends, the log gets its samples by module and offset, most frequent
//! first. ELF modules' offsets are object 0's: their address is
//! 0x10000 + offset (llvm-symbolizer on the build's copy); kernel
//! addresses go to llvm-symbolizer on the unstripped kernel.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::arch::idt::TrapFrame;
use crate::sync::SpinLock;
use crate::task::process::Process;

const SLOTS: usize = 1 << 16;
const KERNEL: u64 = 1 << 47;
const RIP_MASK: u64 = KERNEL - 1;

static ON: AtomicBool = AtomicBool::new(false);
static TARGET: SpinLock<String> = SpinLock::new(String::new());
static NEXT: AtomicUsize = AtomicUsize::new(0);
static WHERE: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static CALLER: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

pub fn init() {
    let line = crate::boot_info().cmdline();
    if let Some(name) = line.split_whitespace().find_map(|w| w.strip_prefix("profile=")) {
        // A process's name is its module's (CMD): an extension given
        // (profile=CMD.EXE) is left out.
        let name = name.split('.').next().unwrap_or(name);
        *TARGET.lock() = name.to_ascii_uppercase();
        ON.store(true, Ordering::Release);
        crate::println!("prof: sampling processes named {name}");
    }
}

fn is_target(p: &Process) -> bool {
    let Some(t) = TARGET.try_lock() else { return false };
    let exe = p.exe();
    let name = exe.name.rsplit(['\\', '/']).next().unwrap_or("");
    let stem = name.split('.').next().unwrap_or("");
    stem.eq_ignore_ascii_case(&t) || name.eq_ignore_ascii_case(&t)
}

/// From the timer interrupt, on every processor.
pub fn sample(f: &TrapFrame) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let c = crate::smp::this();
    let Some(t) = c.current().as_ref() else { return };
    if t.is_idle() {
        return;
    }
    let Some(p) = t.process() else { return };
    if !is_target(&p) {
        return;
    }
    let pid = (p.pid as u64 & 0xffff) << 48;
    let (w, caller) = if f.cs & 3 != 0 {
        (pid | (f.rip & RIP_MASK), f.rip)
    } else {
        (pid | KERNEL | (f.rip & RIP_MASK), t.user_frame().rip)
    };
    let i = NEXT.fetch_add(1, Ordering::Relaxed) % SLOTS;
    CALLER[i].store(caller, Ordering::Relaxed);
    WHERE[i].store(w, Ordering::Release);
}

fn place(p: &Process, a: u64) -> String {
    if a > u32::MAX as u64 {
        return alloc::format!("{a:#x}");
    }
    match crate::api::xproc::module_at(p, a as u32) {
        Some((_, obj, off, name)) => alloc::format!("{name}:{obj}+{off:#x}"),
        None => alloc::format!("{a:#x}"),
    }
}

/// A process ended: log its samples (and forget them).
pub fn process_ended(p: &Process) {
    if !ON.load(Ordering::Acquire) || !is_target(p) {
        return;
    }
    let pid = p.pid as u64 & 0xffff;
    let mut user: BTreeMap<u64, u32> = BTreeMap::new();
    let mut kernel: BTreeMap<u64, u32> = BTreeMap::new();
    let mut callers: BTreeMap<u64, u32> = BTreeMap::new();
    let n = NEXT.load(Ordering::Acquire).min(SLOTS);
    for i in 0..n {
        let w = WHERE[i].load(Ordering::Acquire);
        if w == 0 || w >> 48 != pid {
            continue;
        }
        WHERE[i].store(0, Ordering::Relaxed);
        let rip = w & RIP_MASK;
        if w & KERNEL != 0 {
            *kernel.entry(rip | 0xffff_8000_0000_0000).or_default() += 1;
            *callers.entry(CALLER[i].load(Ordering::Relaxed)).or_default() += 1;
        } else {
            *user.entry(rip).or_default() += 1;
        }
    }
    let total_user: u32 = user.values().sum();
    let total_kernel: u32 = kernel.values().sum();
    crate::println!("prof: process {} ({}): {} samples in user code, {} in the kernel", p.pid, p.exe().name, total_user, total_kernel);
    let top = |m: BTreeMap<u64, u32>, k: usize| -> Vec<(u64, u32)> {
        let mut v: Vec<(u64, u32)> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.truncate(k);
        v
    };
    for (a, n) in top(user, 150) {
        crate::println!("prof: u {n} {}", place(p, a));
    }
    for (a, n) in top(kernel, 60) {
        crate::println!("prof: k {n} {a:#x}");
    }
    for (a, n) in top(callers, 40) {
        crate::println!("prof: c {n} {}", place(p, a));
    }
}
