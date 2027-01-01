//! Debugging aids: Ctrl+Alt+F12 prints every thread to the serial port
//! with its state, where it is in user mode and the kernel return
//! addresses on its stack (symbolise them with llvm-addr2line against the
//! kernel ELF). Locks are only tried, so a dump from a wedged system
//! cannot deadlock; whatever was busy is reported as such.

use crate::task::thread::State;

unsafe extern "C" {
    static __kernel_start: u8;
    static __text_end: u8;
}

fn in_text(v: u64) -> bool {
    let (lo, hi) = unsafe { (&__kernel_start as *const u8 as u64, &__text_end as *const u8 as u64) };
    (lo..hi).contains(&v)
}

/// Return addresses on the current kernel stack above `from`.
fn stack_line(from: u64, top: u64) -> alloc::string::String {
    let mut line = alloc::string::String::new();
    let mut n = 0;
    let mut a = from & !7;
    while a < top && n < 24 {
        let v = unsafe { *(a as *const u64) };
        if in_text(v) {
            line.push_str(&alloc::format!(" {v:x}"));
            n += 1;
        }
        a += 8;
    }
    line
}

/// This CPU's interrupted state and kernel stack (an IPI, or the
/// keyboard interrupt on the CPU that took it).
pub fn dump_cpu(f: &crate::arch::idt::TrapFrame) {
    // One CPU's report at a time (they arrive together).
    static OUT: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());
    let _g = OUT.lock();
    let me = crate::smp::this();
    let cur = crate::task::sched::current_opt();
    let (id, top) = cur.as_ref().map_or((0, 0), |t| (t.id, t.kstack_top()));
    let here = f as *const _ as u64;
    let stack = if top != 0 && (top - 0x10_0000..top).contains(&here) { stack_line(here, top) } else { alloc::string::String::from(" (not on a thread stack)") };
    // Whose thread it is: a thread whose process is gone shows pid 0.
    let who = cur.as_ref().map_or(alloc::string::String::new(), |t| {
        let pid = t.process().map_or(0, |p| p.pid);
        alloc::format!(
            " (pid {} tid {} {:?} exit_requested {} must_complete {})",
            pid,
            t.tid,
            t.state(),
            t.exit_requested(),
            t.must_complete.load(core::sync::atomic::Ordering::Relaxed)
        )
    });
    crate::trace!("cpu {} thread {}{} at {:04x}:{:x} rflags {:x}\n    kernel:{}", me.index(), id, who, f.cs, f.rip, f.rflags, stack);
}

/// The words on a thread's user stack that look like return addresses
/// (in a 32-bit program's code: 0x10000..0x20000000 and above the
/// shared arena's data, a heuristic). `wide`: 64-bit code's.
fn user_stack(p: &crate::task::process::Process, esp: u64, wide: bool) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    let Some(space) = p.space.try_lock() else { return out };
    let root = space.root;
    drop(space);
    let mut n = 0;
    for i in 0..2048u32 {
        let va = esp.wrapping_add(i as u64 * if wide { 8 } else { 4 });
        if va >= 1 << 47 {
            break;
        }
        let Some(pa) = crate::mm::paging::translate(root, va) else { break };
        let p = crate::mm::phys::phys_to_virt(pa) as *const u32;
        let w = unsafe { *p };
        if wide && unsafe { *p.add(1) } != 0 {
            continue;
        }
        if (0x10000..0x7000_0000).contains(&w) && w & 0xffff_0000 != 0 {
            let at = w.wrapping_sub(5);
            // A call before it: E8 rel32 or FF /2.
            let call = crate::mm::paging::translate(root, at as u64).map_or(false, |pa| {
                let b = unsafe { core::slice::from_raw_parts(crate::mm::phys::phys_to_virt(pa) as *const u8, 1) };
                b[0] == 0xe8
            }) || [2u32, 3, 6].iter().any(|&k| {
                crate::mm::paging::translate(root, w.wrapping_sub(k) as u64).map_or(false, |pa| {
                    let b = unsafe { core::slice::from_raw_parts(crate::mm::phys::phys_to_virt(pa) as *const u8, 2) };
                    b[0] == 0xff && (b[1] >> 3) & 7 == 2
                })
            });
            if call {
                out.push_str(&alloc::format!(" {w:08x}"));
                n += 1;
                if n >= 40 {
                    break;
                }
            }
        }
    }
    out
}

/// Print all threads (from the keyboard interrupt); every CPU, this one
/// included, then reports where it was through an IPI.
/// Ctrl+Alt+F12: the thread report on the serial port.
pub fn dump_threads() {
    thread_report();
}

/// Every thread's state, priority and where it is (kernel return
/// addresses for those not running), on the serial port and as text
/// (Rs2QueryThreadReport, the rescue screen's report).
pub fn thread_report() -> alloc::string::String {
    let mut out = alloc::string::String::new();
    macro_rules! emit {
        ($($a:tt)*) => {{
            let s = alloc::format!($($a)*);
            crate::trace!("{}", s);
            out.push_str(&s);
            out.push('\n');
        }};
    }
    emit!("---- threads (Ctrl+Alt+F12) ----");
    let mut v = alloc::string::String::new();
    for i in crate::msi::FIRST..=crate::msi::LAST {
        let n = crate::msi::count(i);
        if n != 0 {
            v.push_str(&alloc::format!(" {i:#x}:{n}"));
        }
    }
    let (slept, polled) = crate::msi::waits();
    emit!("msi counts:{v}; waits that timed out (missed): {}; waits slept {slept}, polled {polled}", crate::msi::missed());
    emit!("timer: {}", crate::bench::summary());
    emit!(
        "tlb shootdowns: {}, {} M cycles waiting",
        crate::smp::SHOOTDOWNS.load(core::sync::atomic::Ordering::Relaxed),
        crate::smp::SHOOTDOWN_CYCLES.load(core::sync::atomic::Ordering::Relaxed) / 1_000_000
    );
    // (Objects not yet freed: more than the lists below show is a leak.)
    emit!(
        "objects: {} processes, {} threads; {} MB free",
        crate::task::process::LIVE.load(core::sync::atomic::Ordering::Relaxed),
        crate::task::thread::LIVE.load(core::sync::atomic::Ordering::Relaxed),
        crate::mm::phys::free_count() >> 8
    );
    let (n, mb) = crate::loader::large_dlls();
    emit!("shared arena: {} MB free; {n} DLLs of 1 MB or more, {mb} MB", crate::vm::shared_avail() >> 20);
    let Some(procs) = crate::task::process::try_all() else {
        emit!("process list busy");
        crate::smp::dump_all();
        return out;
    };
    for p in procs {
        let Some(threads) = p.threads.try_lock().map(|g| g.clone()) else {
            emit!("pid {}: thread list busy", p.pid);
            continue;
        };
        let name = &p.exe().name;
        let name = &name[name.rfind('\\').map_or(0, |i| i + 1)..];
        if let Some((private, resident, shared)) = crate::api::procinfo::memory_kb(&p) {
            emit!("pid {} ({}) memory: {} MB in use of {} MB of its own, {} MB shared", p.pid, name, resident >> 10, private >> 10, shared >> 10);
        }
        for t in threads {
            let state = t.state();
            let f = t.user_frame();
            emit!(
                "pid {} ({}) tid {} id {} {:?} prio {:#x} on_cpu {} user {:04x}:{:08x}",
                p.pid,
                name,
                t.tid,
                t.id,
                state,
                t.priority(),
                t.on_cpu.load(core::sync::atomic::Ordering::Relaxed),
                f.cs,
                f.rip
            );
            if state == State::Running {
                continue;
            }
            if state == State::Blocked {
                emit!("    wake_at {} sleeper {:?} timed_out {}", t.wake_at(), crate::task::sched::is_sleeper(&t), t.timed_out());
            }
            if f.cs & 3 == 3 {
                let wide = f.cs == 0x6b;
                let sp = if wide { f.rsp } else { f.rsp as u32 as u64 };
                emit!("    user esp {:08x} ebp {:08x}:{}", sp, f.rbp, user_stack(&p, sp, wide));
            }
            // Return addresses between the saved stack pointer and the
            // user frame (a heuristic: any word that points into .text).
            let sp = unsafe { *t.rsp_slot() };
            let top = t.kstack_top();
            if !(top - 0x10_0000..top).contains(&sp) {
                continue;
            }
            emit!("    kernel:{}", stack_line(sp, top));
        }
    }
    match crate::task::kthread::try_all() {
        Some(ts) => {
            for t in ts {
                let state = t.state();
                emit!("kernel thread {} id {} {:?} on_cpu {}", t.kname, t.id, state, t.on_cpu.load(core::sync::atomic::Ordering::Relaxed));
                if state == State::Running {
                    continue;
                }
                if state == State::Blocked {
                    emit!("    wake_at {} sleeper {:?} timed_out {}", t.wake_at(), crate::task::sched::is_sleeper(&t), t.timed_out());
                }
                let sp = unsafe { *t.rsp_slot() };
                let top = t.kstack_top();
                if (top - 0x10_0000..top).contains(&sp) {
                    emit!("    kernel:{}", stack_line(sp, top));
                }
            }
        }
        None => emit!("kernel thread list busy"),
    }
    match crate::api::sem::mutex_report() {
        Some(v) => {
            for l in v {
                emit!("{l}");
            }
        }
        None => emit!("semaphore table busy"),
    }
    // (To find what the user stacks' addresses are in.)
    let mut v = alloc::string::String::new();
    for m in crate::loader::try_modules() {
        if let Some(o) = m.objects.first() {
            v.push_str(&alloc::format!(" {}@{:x}", m.name, o.base));
        }
    }
    emit!("modules:{v}");
    emit!("ticks {}", crate::irq::ticks());
    emit!("---- CPUs ----");
    crate::smp::dump_all();
    out
}
