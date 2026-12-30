//! /proc: the container's processes, and what programs ask about the
//! system.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use linux_support::errno::*;
use linux_support::fs::{mode, Stat};

use super::mm::{Backing, R, W, X};
use super::vfs::{Node, View};
use super::{Container, Proc, Res, State, Task};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PNode {
    Root,
    /// /proc/self, /proc/thread-self.
    Myself(bool),
    Pid(i32),
    TaskDir(i32),
    /// A thread's directory.
    Task(i32, i32),
    /// (The process, 0 or the thread, the entry of [`FILES`].)
    File(i32, i32, usize),
    FdDir(i32),
    Fd(i32, i32),
    /// A fixed path ([`FIXED`]), or the part of one that is a directory.
    Fixed(&'static str, bool),
}

/// A process's files; "@": links.
const FILES: &[&str] =
    &["@cwd", "@exe", "@root", "cmdline", "comm", "environ", "maps", "mounts", "mountinfo", "stat", "statm", "status", "limits", "cgroup", "oom_score_adj", "oom_adj", "oom_score", "loginuid", "wchan", "smaps", "io", "uid_map", "gid_map", "setgroups"];

const FIXED: &[&str] = &[
    "/cmdline",
    "/cpuinfo",
    "/filesystems",
    "/loadavg",
    "/meminfo",
    "/mounts",
    "/net/dev",
    "/stat",
    "/swaps",
    "/sys/fs/file-max",
    "/sys/fs/nr_open",
    "/sys/fs/pipe-max-size",
    "/sys/kernel/cap_last_cap",
    "/sys/kernel/hostname",
    "/sys/kernel/ngroups_max",
    "/sys/kernel/osrelease",
    "/sys/kernel/ostype",
    "/sys/kernel/pid_max",
    "/sys/kernel/random/boot_id",
    "/sys/kernel/random/uuid",
    "/sys/kernel/sem",
    "/sys/kernel/shmall",
    "/sys/kernel/shmmax",
    "/sys/kernel/shmmni",
    "/sys/kernel/threads-max",
    "/sys/net/core/somaxconn",
    "/sys/net/ipv4/ip_local_port_range",
    "/sys/net/ipv4/tcp_keepalive_time",
    "/sys/vm/max_map_count",
    "/sys/vm/mmap_min_addr",
    "/sys/vm/nr_hugepages",
    "/sys/vm/overcommit_memory",
    "/sys/vm/overcommit_ratio",
    "/uptime",
    "/version",
];

pub const RELEASE: &str = "6.6.0-rs2";

/// Entries of a fixed directory: (name, its node), each name once.
fn fixed(dir: &'static str) -> Vec<(&'static str, PNode)> {
    let mut v: Vec<(&'static str, PNode)> = Vec::new();
    for f in FIXED {
        let Some(rest) = f.strip_prefix(dir).and_then(|r| r.strip_prefix('/')) else { continue };
        let e = match rest.find('/') {
            Some(n) => (&rest[..n], PNode::Fixed(&f[..dir.len() + 1 + n], true)),
            None => (rest, PNode::Fixed(f, false)),
        };
        if v.last().is_none_or(|l| l.0 != e.0) {
            v.push(e);
        }
    }
    v
}

fn number(n: &[u8]) -> Option<i32> {
    if n.is_empty() || !n.iter().all(|b| b.is_ascii_digit()) || n.len() > 1 && n[0] == b'0' {
        return None;
    }
    core::str::from_utf8(n).ok()?.parse().ok()
}

/// The names of the open files of a process.
fn fds(p: &Proc) -> Vec<i32> {
    p.files.lock().numbers()
}

impl PNode {
    pub fn parent(&self) -> PNode {
        match *self {
            PNode::TaskDir(p) | PNode::FdDir(p) | PNode::File(p, 0, _) => PNode::Pid(p),
            PNode::Task(p, _) => PNode::TaskDir(p),
            PNode::File(p, t, _) => PNode::Task(p, t),
            PNode::Fd(p, _) => PNode::FdDir(p),
            PNode::Fixed(path, _) => match path.rfind('/') {
                Some(n) if n > 0 => PNode::Fixed(&path[..n], true),
                _ => PNode::Root,
            },
            _ => PNode::Root,
        }
    }

    pub fn path(&self) -> Vec<u8> {
        let name = |i: usize| FILES[i].trim_start_matches('@');
        match *self {
            PNode::Root => "/proc".into(),
            PNode::Myself(false) => "/proc/self".into(),
            PNode::Myself(true) => "/proc/thread-self".into(),
            PNode::Pid(p) => format!("/proc/{p}"),
            PNode::TaskDir(p) => format!("/proc/{p}/task"),
            PNode::Task(p, t) => format!("/proc/{p}/task/{t}"),
            PNode::File(p, 0, i) => format!("/proc/{p}/{}", name(i)),
            PNode::File(p, t, i) => format!("/proc/{p}/task/{t}/{}", name(i)),
            PNode::FdDir(p) => format!("/proc/{p}/fd"),
            PNode::Fd(p, n) => format!("/proc/{p}/fd/{n}"),
            PNode::Fixed(p, _) => format!("/proc{p}"),
        }
        .into_bytes()
    }

    fn is_dir(&self) -> bool {
        matches!(self, PNode::Root | PNode::Pid(_) | PNode::TaskDir(_) | PNode::Task(..) | PNode::FdDir(_) | PNode::Fixed(_, true))
    }

    fn is_link(&self) -> bool {
        matches!(self, PNode::Myself(_) | PNode::Fd(..)) || matches!(self, PNode::File(_, _, i) if FILES[*i].starts_with('@'))
    }

    fn pid(&self) -> Option<i32> {
        match *self {
            PNode::Pid(p) | PNode::TaskDir(p) | PNode::Task(p, _) | PNode::File(p, _, _) | PNode::FdDir(p) | PNode::Fd(p, _) => Some(p),
            _ => None,
        }
    }
}

pub fn stat(c: &Container, n: &PNode) -> Res<Stat> {
    let ino = n.path().iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)) >> 8;
    let (mut uid, mut gid) = (0, 0);
    if let Some(pid) = n.pid() {
        let p = c.proc(pid).ok_or(ENOENT)?;
        let cr = p.cred.lock();
        (uid, gid) = (cr.euid, cr.egid);
    }
    let m = match n {
        PNode::FdDir(_) => mode::DIR | 0o500,
        n if n.is_dir() => mode::DIR | 0o555,
        n if n.is_link() => mode::LNK | 0o777,
        PNode::File(_, _, i) if matches!(FILES[*i], "environ") => mode::REG | 0o400,
        PNode::File(_, _, i) if matches!(FILES[*i], "comm" | "oom_score_adj" | "oom_adj") => mode::REG | 0o644,
        _ => mode::REG | 0o444,
    };
    let now = super::real_ns();
    Ok(Stat { ino, mode: m, nlink: 1 + n.is_dir() as u32, uid, gid, atime: now, mtime: now, ctime: now, ..Stat::default() })
}

pub fn lookup(v: &View, dir: &PNode, name: &[u8]) -> Res<PNode> {
    let me = v.proc.as_ref();
    let file = |p: i32, t: i32| FILES.iter().position(|f| f.trim_start_matches('@').as_bytes() == name).map(|i| PNode::File(p, t, i)).ok_or(ENOENT);
    match *dir {
        PNode::Root => match name {
            b"self" if me.is_some() => Ok(PNode::Myself(false)),
            b"thread-self" if me.is_some() => Ok(PNode::Myself(true)),
            _ => {
                if let Some(pid) = number(name) {
                    let c = &v.c;
                    if c.proc(pid).is_some() {
                        return Ok(PNode::Pid(pid));
                    }
                    return c.task(pid).map(|t| PNode::Pid(t.proc.pid)).ok_or(ENOENT);
                }
                fixed("").into_iter().find(|e| e.0.as_bytes() == name).map(|e| e.1).ok_or(ENOENT)
            }
        },
        PNode::Fixed(d, true) => fixed(d).into_iter().find(|e| e.0.as_bytes() == name).map(|e| e.1).ok_or(ENOENT),
        PNode::Pid(p) => match name {
            b"fd" => Ok(PNode::FdDir(p)),
            b"task" => Ok(PNode::TaskDir(p)),
            _ => file(p, 0),
        },
        PNode::Task(p, t) => match name {
            b"fd" => Ok(PNode::FdDir(p)),
            _ => file(p, t),
        },
        PNode::TaskDir(p) => {
            let t = number(name).ok_or(ENOENT)?;
            v.c.task(t).filter(|t| t.proc.pid == p).ok_or(ENOENT)?;
            Ok(PNode::Task(p, t))
        }
        PNode::FdDir(p) => {
            let n = number(name).ok_or(ENOENT)?;
            let q = v.c.proc(p).ok_or(ENOENT)?;
            let r = q.files.lock().get(n).map(|_| PNode::Fd(p, n));
            r.map_err(|_| ENOENT)
        }
        _ => Err(ENOTDIR),
    }
}

/// What a link of /proc leads to: the thing itself, or a path.
pub fn follow(v: &View, n: &PNode) -> Res<Result<Node, Vec<u8>>> {
    let proc = |p: i32| v.c.proc(p).ok_or(ENOENT);
    let allowed = |p: &Proc| if v.cred.euid == 0 || v.cred.euid == p.cred.lock().euid { Ok(()) } else { Err(EACCES) };
    Ok(match *n {
        PNode::Fd(p, fd) => {
            let q = proc(p)?;
            allowed(&q)?;
            let f = q.files.lock().get(fd).map_err(|_| ENOENT)?;
            Ok(f.node())
        }
        PNode::File(p, _, i) => {
            let q = proc(p)?;
            allowed(&q)?;
            match FILES[i] {
                "@cwd" => Ok(q.dirs.lock().cwd.clone()),
                "@root" => Ok(q.dirs.lock().root.clone()),
                _ => Err(q.exe.lock().clone()),
            }
        }
        _ => Err(readlink(v, n)?),
    })
}

pub fn readlink(v: &View, n: &PNode) -> Res<Vec<u8>> {
    let me = v.proc.as_ref().ok_or(ENOENT)?;
    let proc = |p: i32| v.c.proc(p).ok_or(ENOENT);
    Ok(match *n {
        PNode::Myself(false) => format!("{}", me.pid).into_bytes(),
        PNode::Myself(true) => {
            let tid = crate::task::sched::current().linux.get().map_or(me.pid, |t| t.tid);
            format!("{}/task/{tid}", me.pid).into_bytes()
        }
        PNode::Fd(p, fd) => {
            let f = proc(p)?.files.lock().get(fd).map_err(|_| ENOENT)?;
            f.describe(v)
        }
        PNode::File(p, _, i) if n.is_link() => {
            let q = proc(p)?;
            let dirs = q.dirs.lock().clone();
            match FILES[i] {
                "@cwd" => v.path_of(&dirs.cwd),
                "@root" => v.path_of(&dirs.root),
                _ => q.exe.lock().clone(),
            }
        }
        _ => return Err(EINVAL),
    })
}

/// A directory's entries: (name, mode).
pub fn list(c: &Container, dir: &PNode) -> Vec<(Vec<u8>, u32)> {
    let kind = |n: &PNode| if n.is_dir() { mode::DIR } else if n.is_link() { mode::LNK } else { mode::REG };
    let num = |n: i32, m: u32| (format!("{n}").into_bytes(), m);
    let mut v = Vec::new();
    match *dir {
        PNode::Root => {
            v.extend(fixed("").iter().map(|e| (e.0.as_bytes().to_vec(), kind(&e.1))));
            v.push((b"self".to_vec(), mode::LNK));
            v.push((b"thread-self".to_vec(), mode::LNK));
            v.extend(c.procs.lock().keys().map(|&p| num(p, mode::DIR)));
        }
        PNode::Fixed(d, true) => v.extend(fixed(d).iter().map(|e| (e.0.as_bytes().to_vec(), kind(&e.1)))),
        PNode::Pid(p) | PNode::Task(p, _) => {
            v.extend(FILES.iter().enumerate().map(|(i, f)| (f.trim_start_matches('@').as_bytes().to_vec(), kind(&PNode::File(p, 0, i)))));
            v.push((b"fd".to_vec(), mode::DIR));
            if matches!(dir, PNode::Pid(_)) {
                v.push((b"task".to_vec(), mode::DIR));
            }
        }
        PNode::TaskDir(p) => {
            if let Some(q) = c.proc(p) {
                v.extend(q.tasks.lock().iter().map(|t| num(t.tid, mode::DIR)));
            }
        }
        PNode::FdDir(p) => {
            if let Some(q) = c.proc(p) {
                v.extend(fds(&q).into_iter().map(|n| num(n, mode::LNK)));
            }
        }
        _ => {}
    }
    v
}

fn state_letter(p: &Proc, t: Option<&Arc<Task>>) -> (char, &'static str) {
    match *p.state.lock() {
        State::Zombie(_) => return ('Z', "zombie"),
        State::Stopped(..) => return ('T', "stopped"),
        _ => {}
    }
    let t = t.cloned().or_else(|| p.tasks.lock().first().cloned());
    let running = t.and_then(|t| t.thread.get().and_then(|t| t.upgrade())).is_some_and(|t| t.state() != crate::task::thread::State::Blocked);
    if running { ('R', "running") } else { ('S', "sleeping") }
}

fn maps(p: &Proc, v: &View) -> String {
    // (Paths are made without the memory's lock.)
    let l: Vec<(u64, super::mm::Vma)> = p.mm.lock().vmas.iter().map(|(&a, m)| (a, m.clone())).collect();
    let mut s = String::new();
    for (lo, m) in l {
        let c = |b: u8, ch: char| if m.prot & b != 0 { ch } else { '-' };
        let (off, dev, ino, name) = match &m.backing {
            Backing::Zero => (0, 0, 0, String::from(m.name)),
            Backing::File(h, first) => {
                let name = if m.name.is_empty() { p.mapped_name(h) } else { m.name.into() };
                (*first * 4096, h.fs.id, h.ino, name)
            }
        };
        let _ = v;
        s += &format!("{:08x}-{:08x} {}{}{}{} {:08x} 00:{:02x} {:<26} {}\n", lo, m.end, c(R, 'r'), c(W, 'w'), c(X, 'x'), if m.shared { 's' } else { 'p' }, off, dev, ino, name);
    }
    s
}

impl Proc {
    /// A name for a mapped file: the program's, where it is that.
    fn mapped_name(&self, h: &super::vfs::Held) -> String {
        if h.fs.kind == "shm" {
            return "/dev/zero (deleted)".into();
        }
        let same = self.mm.lock().exe.as_ref().is_some_and(|e| e.is(h));
        if same { String::from_utf8_lossy(&self.exe.lock()).into_owned() } else { format!("/inode/{}", h.ino) }
    }
}

fn mounts(c: &Container, info: bool) -> String {
    let mut s = String::from(if info { "20 1 0:20 / / rw,relatime - overlay overlay rw\n" } else { "overlay / overlay rw,relatime 0 0\n" });
    let l: Vec<(String, &'static str, bool)> = c
        .mounts
        .lock()
        .iter()
        .map(|m| (String::from_utf8_lossy(&m.path).into_owned(), if let Node::Mem(h) = &m.to { h.fs.kind } else { "proc" }, m.read_only))
        .collect();
    for (i, (p, k, ro)) in l.iter().enumerate() {
        let rw = if *ro { "ro" } else { "rw" };
        s += &if info { format!("{} 20 0:{} / {p} {rw},relatime - {k} {k} {rw}\n", 21 + i, 21 + i) } else { format!("{k} {p} {k} {rw},relatime 0 0\n") };
    }
    s
}

/// The text of a file of /proc.
pub fn read(v: &View, n: &PNode) -> Res<Vec<u8>> {
    let c = &v.c;
    match *n {
        PNode::Fixed(p, false) => Ok(fixed_text(v, p).into_bytes()),
        PNode::File(pid, tid, i) => {
            let p = c.proc(pid).ok_or(ESRCH)?;
            let t = (tid != 0).then(|| c.task(tid)).flatten();
            let comm = String::from_utf8_lossy(&t.as_ref().map_or_else(|| p.comm.lock().clone(), |t| t.comm.lock().clone())).into_owned();
            let id = if tid != 0 { tid } else { pid };
            let ppid = p.ppid.load(Ordering::Relaxed);
            let (pages, resident) = {
                let mm = p.mm.lock();
                (mm.mapped / 4096, mm.resident())
            };
            let threads = p.tasks.lock().len();
            Ok(match FILES[i] {
                "cmdline" | "environ" => {
                    let mut mm = p.mm.lock();
                    let (lo, hi) = if FILES[i] == "cmdline" { mm.args } else { mm.env };
                    let mut b = super::buffer((hi - lo).min(1 << 20) as usize)?;
                    let _ = mm.read(lo, &mut b);
                    b
                }
                "comm" => format!("{comm}\n").into_bytes(),
                "maps" | "smaps" => maps(&p, v).into_bytes(),
                "mounts" => mounts(c, false).into_bytes(),
                "mountinfo" => mounts(c, true).into_bytes(),
                "statm" => format!("{pages} {resident} 0 0 0 {pages} 0\n").into_bytes(),
                "stat" => {
                    let cpu = p.cpu_ns() / 10_000_000;
                    let kids = p.child_cpu.load(Ordering::Relaxed) / 10_000_000;
                    format!(
                        "{id} ({comm}) {} {ppid} {} {} 0 -1 4194304 0 0 0 0 {cpu} 0 {kids} 0 20 0 {threads} 0 {} {} {resident} 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
                        state_letter(&p, t.as_ref()).0,
                        p.pgid.load(Ordering::Relaxed),
                        p.sid.load(Ordering::Relaxed),
                        p.started / 10_000_000,
                        pages * 4096,
                    )
                    .into_bytes()
                }
                "status" => {
                    let cr = p.cred.lock().clone();
                    let (l, w) = state_letter(&p, t.as_ref());
                    let groups: String = cr.groups.iter().map(|g| format!("{g} ")).collect();
                    let (mut ign, mut cgt) = (0u64, 0u64);
                    for (i, a) in p.sig.lock().actions.iter().enumerate() {
                        match a.handler {
                            0 => {}
                            1 => ign |= 1 << i,
                            _ => cgt |= 1 << i,
                        }
                    }
                    let blk = t.or_else(|| p.tasks.lock().first().cloned()).map_or(0, |t| t.sig.lock().mask);
                    let caps = if cr.euid == 0 { super::sys::CAPS } else { 0 };
                    format!(
                        "Name:\t{comm}\nUmask:\t{:04o}\nState:\t{l} ({w})\nTgid:\t{pid}\nNgid:\t0\nPid:\t{id}\nPPid:\t{ppid}\nTracerPid:\t0\nUid:\t{}\t{}\t{}\t{}\nGid:\t{}\t{}\t{}\t{}\nFDSize:\t256\nGroups:\t{groups}\nVmPeak:\t{} kB\nVmSize:\t{} kB\nVmRSS:\t{} kB\nThreads:\t{threads}\nSigQ:\t0/1024\nSigPnd:\t{:016x}\nSigBlk:\t{blk:016x}\nSigIgn:\t{ign:016x}\nSigCgt:\t{cgt:016x}\nCapInh:\t{:016x}\nCapPrm:\t{caps:016x}\nCapEff:\t{caps:016x}\nCapBnd:\t{:016x}\nCapAmb:\t{:016x}\nNoNewPrivs:\t0\nSeccomp:\t0\nCpus_allowed_list:\t0-{}\n",
                        p.dirs.lock().umask,
                        cr.uid, cr.euid, cr.suid, cr.euid, cr.gid, cr.egid, cr.sgid, cr.egid,
                        pages * 4, pages * 4, resident * 4,
                        0, 0, super::sys::CAPS, 0,
                        crate::smp::online_count() - 1
                    )
                    .into_bytes()
                }
                "limits" => {
                    let l = *p.limits.lock();
                    let mut s = String::from("Limit                     Soft Limit           Hard Limit           Units     \n");
                    for (i, name, unit) in [(3, "Max stack size", "bytes"), (6, "Max processes", "processes"), (7, "Max open files", "files"), (9, "Max address space", "bytes")] {
                        let n = |v: u64| if v == u64::MAX { String::from("unlimited") } else { format!("{v}") };
                        s += &format!("{:<25} {:<20} {:<20} {:<10}\n", name, n(l[i].0), n(l[i].1), unit);
                    }
                    s.into_bytes()
                }
                "cgroup" => b"0::/\n".to_vec(),
                "oom_score_adj" | "oom_adj" | "oom_score" | "wchan" => b"0\n".to_vec(),
                "loginuid" => b"4294967295".to_vec(),
                "uid_map" | "gid_map" => b"         0          0 4294967295\n".to_vec(),
                "setgroups" => b"allow\n".to_vec(),
                "io" => b"rchar: 0\nwchar: 0\nsyscr: 0\nsyscw: 0\nread_bytes: 0\nwrite_bytes: 0\ncancelled_write_bytes: 0\n".to_vec(),
                _ => return Err(EINVAL),
            })
        }
        _ => Err(EISDIR),
    }
}

fn uuid(seed: Option<[u8; 16]>) -> String {
    let mut b = seed.unwrap_or_default();
    if seed.is_none() {
        crate::chardev::random_fill(&mut b);
    }
    b[6] = b[6] & 15 | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}\n", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

fn fixed_text(v: &View, p: &str) -> String {
    use crate::mm::phys;
    let up = super::mono_ns();
    let cpus = crate::smp::online_count();
    let secs = |ns: u64| format!("{}.{:02}", ns / 1_000_000_000, ns / 10_000_000 % 100);
    match p {
        "/cmdline" => "rs2\n".into(),
        "/cpuinfo" => {
            let mut brand = Vec::new();
            for l in 0x8000_0002..=0x8000_0004u32 {
                let r = crate::arch::cpuid(l, 0);
                for w in [r.0, r.1, r.2, r.3] {
                    brand.extend_from_slice(&w.to_le_bytes());
                }
            }
            let brand = String::from_utf8_lossy(&brand).trim_matches(|c| c == '\0' || c == ' ').into();
            let brand: String = brand;
            let r = crate::arch::cpuid(0, 0);
            let vendor: Vec<u8> = [r.1, r.3, r.2].iter().flat_map(|w| w.to_le_bytes()).collect();
            let f = crate::arch::cpuid(1, 0).0;
            let mhz = crate::rtc::tsc_per_ms() / 1000;
            (0..cpus)
                .map(|i| {
                    format!(
                        "processor\t: {i}\nvendor_id\t: {}\ncpu family\t: {}\nmodel\t\t: {}\nmodel name\t: {brand}\nstepping\t: {}\ncpu MHz\t\t: {mhz}.000\ncache size\t: 4096 KB\nphysical id\t: 0\nsiblings\t: {cpus}\ncore id\t\t: {i}\ncpu cores\t: {cpus}\nfpu\t\t: yes\nflags\t\t: fpu tsc cx8 cmov mmx fxsr sse sse2 syscall nx lm\nbogomips\t: {}.00\nclflush size\t: 64\ncache_alignment\t: 64\naddress sizes\t: 40 bits physical, 48 bits virtual\n\n",
                        String::from_utf8_lossy(&vendor),
                        (f >> 8 & 15) + (f >> 20 & 255),
                        f >> 4 & 15 | f >> 12 & 0xf0,
                        f & 15,
                        mhz * 2
                    )
                })
                .collect()
        }
        "/filesystems" => "nodev\tproc\nnodev\ttmpfs\nnodev\toverlay\n\tvolume\nnodev\tsysfs\n".into(),
        "/loadavg" => format!("0.00 0.00 0.00 1/{} {}\n", v.c.procs.lock().len(), v.proc.as_ref().map_or(1, |p| p.pid)),
        "/meminfo" => {
            let (t, f, c) = (phys::total_frames() * 4, phys::free_count() * 4, super::volume::cached() * 4);
            let a = f + c;
            format!("MemTotal:       {t:>8} kB\nMemFree:        {f:>8} kB\nMemAvailable:   {a:>8} kB\nBuffers:               0 kB\nCached:         {c:>8} kB\nSwapCached:            0 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\nShmem:                 0 kB\nCommitLimit:    {t:>8} kB\nCommitted_AS:          0 kB\nHugePages_Total:       0\nHugePages_Free:        0\nHugepagesize:       2048 kB\n")
        }
        "/mounts" => mounts(&v.c, false),
        "/net/dev" => "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n".into(),
        "/stat" => {
            let j = up / 10_000_000;
            let mut s = format!("cpu  0 0 0 {} 0 0 0 0 0 0\n", j * cpus as u64);
            (0..cpus).for_each(|i| s += &format!("cpu{i} 0 0 0 {j} 0 0 0 0 0 0\n"));
            s + &format!("intr 0\nctxt 0\nbtime {}\nprocesses {}\nprocs_running 1\nprocs_blocked 0\n", (super::real_ns() - up as i64) / 1_000_000_000, v.c.procs.lock().len())
        }
        "/swaps" => "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n".into(),
        "/uptime" => format!("{} {}\n", secs(up), secs(up)),
        "/version" => format!("Linux version {RELEASE} (rs2) #1 SMP\n"),
        "/sys/fs/file-max" | "/sys/fs/nr_open" => "1048576\n".into(),
        "/sys/fs/pipe-max-size" => "1048576\n".into(),
        "/sys/kernel/cap_last_cap" => "40\n".into(),
        "/sys/kernel/hostname" => String::from_utf8_lossy(&v.c.hostname.lock()).into_owned() + "\n",
        "/sys/kernel/ngroups_max" => "65536\n".into(),
        "/sys/kernel/osrelease" => format!("{RELEASE}\n"),
        "/sys/kernel/ostype" => "Linux\n".into(),
        "/sys/kernel/pid_max" => "4194304\n".into(),
        "/sys/kernel/threads-max" => "65536\n".into(),
        "/sys/kernel/random/uuid" => uuid(None),
        "/sys/kernel/random/boot_id" => {
            static BOOT: crate::sync::SpinLock<Option<[u8; 16]>> = crate::sync::SpinLock::new(None);
            let mut b = [0; 16];
            crate::chardev::random_fill(&mut b);
            let b = *BOOT.lock().get_or_insert(b);
            uuid(Some(b))
        }
        "/sys/kernel/sem" => "32000\t1024000000\t500\t32000\n".into(),
        "/sys/kernel/shmall" | "/sys/kernel/shmmax" => "18446744073692774399\n".into(),
        "/sys/kernel/shmmni" => "4096\n".into(),
        "/sys/net/core/somaxconn" => "4096\n".into(),
        "/sys/net/ipv4/ip_local_port_range" => "32768\t60999\n".into(),
        "/sys/net/ipv4/tcp_keepalive_time" => "7200\n".into(),
        "/sys/vm/max_map_count" => "65530\n".into(),
        "/sys/vm/mmap_min_addr" => "65536\n".into(),
        "/sys/vm/overcommit_ratio" => "50\n".into(),
        _ => "0\n".into(),
    }
}
