//! Loading a program: ELF files, their dynamic linker, scripts, and the
//! stack a program starts with.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use linux_support::elf::{self, Elf, EHDR, PF_R, PF_W, PF_X};
use linux_support::errno::*;
use linux_support::fs::mode;

use super::mm::{Backing, Mm, R, STACK_SIZE, TOP, W, X};
use super::vfs::{Held, Node, View};
use super::{Proc, Res, Task};
use crate::arch::idt::TrapFrame;

/// The most arguments and environment take.
const ARGS_MAX: usize = 2 << 20;

struct Program {
    file: Held,
    elf: Elf,
}

/// A file to run: readable as such, a regular file, allowed.
fn runnable(v: &View, n: &Node) -> Res<Held> {
    let st = n.stat(&v.c)?;
    if !st.is_file() {
        return Err(EACCES);
    }
    v.cred.may(&st, 1)?;
    Ok(n.mem().map_err(|_| EACCES)?.clone())
}

fn read_at(h: &Held, off: u64, len: usize) -> Res<Vec<u8>> {
    let mut b = super::buffer(len)?;
    let n = h.fs.fs.lock().read(h.ino, off, &mut b)?;
    b.truncate(n);
    Ok(b)
}

fn program(file: Held) -> Res<Program> {
    let head = read_at(&file, 0, EHDR)?;
    let (off, len) = Elf::table(&head)?;
    let elf = Elf::parse(&head, &read_at(&file, off, len)?)?;
    Ok(Program { file, elf })
}

fn random() -> u64 {
    let mut b = [0; 8];
    crate::chardev::random_fill(&mut b);
    u64::from_le_bytes(b)
}

/// Map a program's segments, moved by `base`.
fn map(mm: &mut Mm, p: &Program, base: u64, name: &'static str) -> Res<()> {
    for s in &p.elf.segments {
        let prot = (if s.flags & PF_R != 0 { R } else { 0 }) | if s.flags & PF_W != 0 { W } else { 0 } | if s.flags & PF_X != 0 { X } else { 0 };
        let at = base + s.vaddr;
        let lo = at & !0xfff;
        let file_end = at + s.filesz;
        let end = (at + s.memsz).next_multiple_of(4096);
        let mapped = if s.filesz > 0 { file_end.next_multiple_of(4096) } else { lo };
        if mapped > lo {
            mm.map(lo, mapped - lo, prot, false, true, false, Backing::File(p.file.clone(), s.offset / 4096), name)?;
            if s.memsz > s.filesz && prot & W != 0 && file_end % 4096 != 0 {
                let zero = [0u8; 4096];
                mm.write(file_end, &zero[..(mapped - file_end) as usize])?;
            }
        }
        if end > mapped {
            mm.map(mapped, end - mapped, prot, false, true, false, Backing::Zero, name)?;
        }
    }
    Ok(())
}

/// execve: `p` (whose thread `t` asks for it; None: a new process without
/// threads) runs `path` from now on. The frame the program starts with.
pub fn exec(p: &Arc<Proc>, t: Option<&Arc<Task>>, v: &View, start: Node, mut argv: Vec<Vec<u8>>, envp: Vec<Vec<u8>>, path: Vec<u8>) -> Res<TrapFrame> {
    let mut file = runnable(v, &start)?;
    // Scripts.
    let mut shown = path.clone();
    let cwd = p.dirs.lock().cwd.clone();
    let mut exe_node = start;
    for depth in 0.. {
        let head = read_at(&file, 0, 256)?;
        let Some((interp, arg)) = elf::shebang(&head) else { break };
        if depth == 5 {
            return Err(ELOOP);
        }
        let mut a: Vec<Vec<u8>> = alloc::vec![interp.to_vec()];
        a.extend(arg.map(|a| a.to_vec()));
        a.push(shown);
        a.extend(argv.into_iter().skip(1));
        argv = a;
        shown = interp.to_vec();
        exe_node = v.find(&cwd, &shown, true)?;
        file = runnable(v, &exe_node)?;
    }
    let st = exe_node.stat(&v.c)?;
    let main = program(file)?;
    let linker = match main.elf.interp {
        Some((off, len)) => {
            let mut n = read_at(&main.file, off, len.min(4096) as usize)?;
            n.truncate(n.iter().position(|&b| b == 0).unwrap_or(n.len()));
            Some(program(runnable(v, &v.find(&cwd, &n, true)?)?)?)
        }
        None => None,
    };
    if argv.iter().chain(&envp).map(|s| s.len() + 9).sum::<usize>() > ARGS_MAX {
        return Err(E2BIG);
    }
    if argv.is_empty() {
        argv.push(Vec::new());
    }
    // The real path of the program, for /proc/PID/exe.
    let exe = if shown.first() == Some(&b'/') { shown.clone() } else { v.path_in(&cwd, &shown) };
    let comm: Vec<u8> = path.rsplit(|&b| b == b'/').next().unwrap_or(&path).iter().take(15).copied().collect();
    // From here on the old program is gone.
    if let Some(t) = t {
        p.end_others(t)?;
    }
    let mut cred = p.cred.lock().clone();
    if st.mode & mode::SUID != 0 {
        cred.euid = st.uid;
    }
    if st.mode & (mode::SGID | 0o010) == mode::SGID | 0o010 {
        cred.egid = st.gid;
    }
    let secure = cred.euid != cred.uid || cred.egid != cred.gid;
    cred.suid = cred.euid;
    cred.sgid = cred.egid;
    let made = {
        let mut mm = p.mm.lock();
        mm.clear();
        build(&mut mm, &main, linker.as_ref(), &argv, &envp, &path, &cred, secure)
    };
    let (rip, rsp) = match made {
        Ok(r) => r,
        Err(e) => {
            crate::println!("linux: no memory for {} (error {e})", alloc::string::String::from_utf8_lossy(&path));
            if t.is_some() {
                p.end(super::signal::SIGKILL);
            }
            return Err(e);
        }
    };
    *p.cred.lock() = cred;
    if let Some(os) = p.os.upgrade() {
        os.set_foreign_exe(&super::shown_name(&exe), &alloc::string::String::from_utf8_lossy(&exe));
    }
    *p.exe.lock() = exe;
    *p.comm.lock() = comm.clone();
    let gone = p.files.lock().take_cloexec();
    drop(gone);
    for a in p.sig.lock().actions.iter_mut() {
        if a.handler > 1 {
            *a = Default::default();
        } else {
            a.flags = 0;
            a.mask = 0;
        }
    }
    let timers = core::mem::take(&mut *p.timers.lock());
    drop(timers);
    if let Some(t) = t {
        *t.comm.lock() = comm;
        t.sig.lock().alt = (0, 2, 0);
        t.clear_tid.store(0, Ordering::Relaxed);
        t.fs_base.store(0, Ordering::Relaxed);
        t.gs_base.store(0, Ordering::Relaxed);
        let th = super::sched::current();
        let fpu = unsafe { &mut **th.fpu.get() };
        *fpu = *crate::task::thread::ThreadFpu::initial();
        crate::arch::fpu_restore(fpu);
        th.fpu_cpu.store(0, Ordering::Relaxed);
    }
    p.execed.store(true, Ordering::Release);
    p.note.fire();
    Ok(super::first_frame(rip, rsp))
}

#[allow(clippy::too_many_arguments)]
fn build(mm: &mut Mm, main: &Program, linker: Option<&Program>, argv: &[Vec<u8>], envp: &[Vec<u8>], path: &[u8], cred: &super::vfs::Cred, secure: bool) -> Res<(u64, u64)> {
    let (lo, hi) = main.elf.span();
    // Up to 1 TB of difference from run to run.
    let slide = |bits: u32| (random() & ((1 << bits) - 1)) << 12;
    let base = if main.elf.dynamic { 0x5555_0000_0000 + slide(24) - lo } else { 0 };
    map(mm, main, base, "")?;
    mm.exe = Some(main.file.clone());
    let entry = base + main.elf.entry;
    let (rip, link_base) = match linker {
        Some(l) => {
            let (llo, lhi) = l.elf.span();
            // A place for all of it, which its segments then take.
            let at = mm.map(0, lhi - llo + slide(8), 0, false, false, false, Backing::Zero, "")?;
            let b = at - llo;
            mm.unmap(at, lhi - llo)?;
            map(mm, l, b, "")?;
            (b + l.elf.entry, b)
        }
        None => (entry, 0),
    };
    mm.brk_base = base + hi + slide(8);
    mm.brk = mm.brk_base;
    mm.map(TOP - STACK_SIZE, STACK_SIZE, R | W, false, true, false, Backing::Zero, "[stack]")?;
    // From the top down: strings, then the vectors.
    let mut sp = TOP - 16 - (random() & 0xff0);
    let mut put = |mm: &mut Mm, s: &[u8]| -> Res<u64> {
        sp -= s.len() as u64 + 1;
        mm.write(sp, s)?;
        mm.write(sp + s.len() as u64, &[0])?;
        Ok(sp)
    };
    let name_at = put(mm, path)?;
    let platform = put(mm, b"x86_64")?;
    let mut noise = [0u8; 16];
    crate::chardev::random_fill(&mut noise);
    let random_at = put(mm, &noise)?;
    // In order in memory, the arguments first (ps shows them so).
    let total: u64 = argv.iter().chain(envp).map(|s| s.len() as u64 + 1).sum();
    sp -= total;
    let mut at = sp;
    let mut lists = [Vec::new(), Vec::new()];
    for (l, from) in lists.iter_mut().zip([argv, envp]) {
        for s in from {
            l.push(at);
            mm.write(at, s)?;
            at += s.len() as u64;
            mm.write(at, &[0])?;
            at += 1;
        }
    }
    let args_end = lists[1].first().copied().unwrap_or(at);
    mm.args = (sp, args_end);
    mm.env = (args_end, at);
    let mut w: Vec<u64> = alloc::vec![argv.len() as u64];
    for l in &lists {
        w.extend(l);
        w.push(0);
    }
    let aux = [
        (3, main.elf.phdr.map_or(0, |p| base + p)),
        (4, elf::PHDR as u64),
        (5, main.elf.phnum as u64),
        (6, 4096),
        (7, link_base),
        (8, 0),
        (9, entry),
        (11, cred.uid as u64),
        (12, cred.euid as u64),
        (13, cred.gid as u64),
        (14, cred.egid as u64),
        (15, platform),
        (16, crate::arch::cpuid(1, 0).3 as u64),
        (17, 100),
        (23, secure as u64),
        (25, random_at),
        (31, name_at),
        // What a signal's frame takes at most.
        (51, 2048),
        (0, 0),
    ];
    for (k, v) in aux {
        w.push(k);
        w.push(v);
    }
    let sp = (sp - w.len() as u64 * 8) & !15;
    let b: Vec<u8> = w.iter().flat_map(|v| v.to_le_bytes()).collect();
    mm.write(sp, &b)?;
    Ok((rip, sp))
}
