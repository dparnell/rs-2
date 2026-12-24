//! `TASKMGR /SELFTEST`: the arithmetic, the sorting and the kernel's
//! numbers (this process's processor time and memory follow what it does).
//! PASS/FAIL lines on the serial port.

use alloc::vec::Vec;

use pmkit::RectL;

use crate::data::{self, Process, Sample, System};
use crate::details;
use crate::list::{col, Cell, Hit, List, Row};
use crate::trace;

struct T {
    fails: u32,
}

impl T {
    fn check(&mut self, ok: bool, what: &str) {
        trace(&[if ok { b"PASS " } else { b"FAIL " }, what.as_bytes()].concat());
        self.fails += !ok as u32;
    }
}

fn now() -> u64 {
    let mut t = 0u64;
    unsafe { os2::DosTmrQueryTime(&mut t) };
    t
}

fn me(s: &Sample) -> Process {
    s.procs.iter().find(|p| p.pid == data::own_pid()).cloned().unwrap_or_default()
}

pub fn run(hab: u32) -> u32 {
    let mut t = T { fails: 0 };
    // Arithmetic and text.
    t.check(data::share(1, 8) == 125 && data::share(9, 8) == 1000 && data::share(1, 0) == 0, "shares are tenths of a percent, at most 100%");
    t.check(data::tenths(125) == b"12.5" && data::time(3_725_000_000) == b"1:02:05" && data::kb(12345) == b"12,345 K", "numbers as text");
    let one = |pid, started, cpu| Process { pid, started, cpu, ..Default::default() };
    let sample = |now, procs| Sample { sys: System { now, busy: alloc::vec![0; 2], ..Default::default() }, procs, tasks: Vec::new() };
    let old = sample(1000, alloc::vec![one(5, 1, 100), one(6, 1, 900)]);
    let mut new = sample(2000, alloc::vec![one(5, 1, 1100), one(6, 1500, 200)]);
    data::loads(&old, &mut new);
    t.check(new.procs[0].load == 500, "one of two processors is 50%");
    t.check(new.procs[1].load == 100, "a process ID used again starts from nothing");
    // The list.
    let row = |k: u32, n: &[u8], v: u64| Row { key: k, cells: alloc::vec![Cell::Text(n.to_vec()), Cell::Num(v, Vec::new())] };
    let mut l = List::new(1, true);
    l.cols = alloc::vec![col(b"Name", 100, false), col(b"N", 50, true)];
    l.set(alloc::vec![row(1, b"b", 9), row(2, b"A", 10), row(3, b"c", 10)]);
    let keys = |l: &List| l.rows.iter().map(|r| r.key).collect::<Vec<u32>>();
    t.check(keys(&l) == [2, 3, 1], "numbers sort as numbers, equal ones by key");
    l.selected = Some(1);
    l.sort_by(0);
    t.check(keys(&l) == [2, 1, 3] && l.index() == Some(1), "names sort in either case and the selection stays");
    l.set(alloc::vec![row(2, b"A", 1)]);
    t.check(l.selected.is_none(), "the selection goes with its row");
    let r = RectL::new(0, 0, 200, 100);
    t.check(matches!(l.hit(&r, 10, 99, 95), Hit::Edge(0)) && matches!(l.hit(&r, 10, 120, 95), Hit::Header(1)) && matches!(l.hit(&r, 10, 20, 80), Hit::Row(0)), "clicks find the header, a column's edge and a row");
    // The kernel's numbers.
    let Some(a) = data::sample(hab, &Sample::default()) else {
        t.check(false, "Rs2QueryProcessInfo answers");
        return t.fails;
    };
    let pa = me(&a);
    t.check(pa.pid != 0 && pa.name().eq_ignore_ascii_case(b"TASKMGR.EXE") && pa.threads >= 1, "this process is in the list");
    t.check(a.procs.iter().any(|p| p.pid == 0 && p.threads > 0), "the kernel's threads are in it");
    t.check(a.sys.free < a.sys.total && a.sys.total > 32 << 10, "installed and free memory");
    let mut n = [0u32; 1];
    unsafe { os2::DosQuerySysInfo(26, 26, n.as_mut_ptr(), 4) };
    t.check(a.sys.busy.len() == n[0] as usize, "a busy time per processor");
    // 8 MB written to is 8 MB more.
    const SIZE: usize = 8 << 20;
    let mut big = alloc::vec![0u8; SIZE];
    for i in (0..SIZE).step_by(4096) {
        unsafe { big.as_mut_ptr().add(i).write_volatile(1) };
    }
    let mut freq = 0;
    unsafe { os2::DosTmrQueryFreq(&mut freq) };
    let from = now();
    while now() - from < freq as u64 / 2 {
        core::hint::spin_loop();
    }
    let b = data::sample(hab, &a).unwrap_or_default();
    let pb = me(&b);
    core::hint::black_box(&big);
    let grown = pb.memory.saturating_sub(pa.memory);
    t.check((8 << 10..12 << 10).contains(&grown), &alloc::format!("memory written to counts ({grown} KB for 8192)"));
    t.check(pb.committed >= pa.committed + (8 << 10), "and is committed");
    let used = pb.cpu.saturating_sub(pa.cpu);
    let span = b.sys.now - a.sys.now;
    t.check(used > 300_000 && used <= span + 1000, &alloc::format!("a busy half second counts ({used} of {span} microseconds)"));
    let sum: u32 = b.procs.iter().map(|p| p.load).sum();
    t.check(sum <= 1010, &alloc::format!("all processes together use at most all processors ({sum} tenths of a percent)"));
    let busy: u64 = b.sys.busy.iter().zip(&a.sys.busy).map(|(x, y)| x - y).sum();
    let all: u64 = b.procs.iter().map(|p| p.cpu - a.procs.iter().find(|q| q.pid == p.pid && q.started == p.started).map_or(0, |q| q.cpu)).sum();
    t.check(all.abs_diff(busy) < busy / 10 + 20_000, &alloc::format!("the processes' time is the processors' busy time ({all} and {busy} microseconds)"));
    drop(big);
    let c = me(&data::sample(hab, &b).unwrap_or_default());
    t.check(c.memory + (6 << 10) < pb.memory, "memory given back is not counted any more");
    // Idle.
    let s0 = me(&data::sample(hab, &Sample::default()).unwrap_or_default());
    unsafe { os2::DosSleep(300) };
    let s1 = me(&data::sample(hab, &Sample::default()).unwrap_or_default());
    t.check(s1.cpu - s0.cpu < 100_000, &alloc::format!("a sleeping process uses none ({} microseconds of 300000)", s1.cpu - s0.cpu));
    // Details.
    let ts = details::threads(pa.pid);
    let sum: u64 = ts.iter().map(|x| x.cpu).sum();
    t.check(ts.len() == s1.threads as usize && sum + 50_000 > s1.cpu, "its threads and their time");
    t.check(details::threads(0).iter().any(|x| !x.name.is_empty()), "kernel threads have names");
    t.check(details::parameters(&pa).eq_ignore_ascii_case(b"/SELFTEST"), "its parameters");
    let (files, mods) = details::files_and_modules(pa.pid);
    t.check(mods.iter().any(|m| m.to_ascii_uppercase().ends_with(b"PMWIN.DLL")), &alloc::format!("its libraries ({}) and files ({})", mods.len(), files.len()));
    trace(alloc::format!("taskmgr selftest done: {} failure(s)", t.fails).as_bytes());
    t.fails
}
