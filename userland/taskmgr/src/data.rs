//! What the Task Manager shows: the kernel's list of processes
//! (Rs2QueryProcessInfo), the window list, the load worked out from two
//! samples, and their text. Nothing here draws.

use alloc::vec::Vec;

use pmkit::{file_name, num_sep, rd32, until_nul, SwCntrl};

unsafe extern "C" {
    #[link_name = "RS2API.30"]
    fn Rs2QueryProcessInfo(buf: *mut u8, cb: u32, needed: *mut u32) -> u32;
    #[link_name = "PMSHAPI.126"]
    fn WinQuerySwitchList(hab: u32, buf: *mut u8, cb: u32) -> u32;
}

pub const F_PM: u32 = 1;
pub const F_BACKGROUND: u32 = 2;
pub const F_WIN32: u32 = 4;
pub const F_64BIT: u32 = 8;
pub const F_16BIT: u32 = 16;

/// Samples the graphs show.
pub const HISTORY: usize = 120;

#[derive(Clone, Default)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub session: u32,
    pub threads: u32,
    pub handles: u32,
    pub priority: u32,
    pub flags: u32,
    /// Processor time and when it started, microseconds.
    pub cpu: u64,
    pub started: u64,
    /// KB: private committed, private in memory, shared in memory, private
    /// in the swap file.
    pub committed: u32,
    pub memory: u32,
    pub shared: u32,
    pub swapped: u32,
    pub path: Vec<u8>,
    pub cmdline: u32,
    /// Share of all processors since the last sample, in tenths of a
    /// percent.
    pub load: u32,
    /// The title of its (first) window list entry.
    pub title: Vec<u8>,
}

impl Process {
    /// The program's file name.
    pub fn name(&self) -> Vec<u8> {
        if self.pid == 0 {
            return b"(system)".to_vec();
        }
        file_name(&self.path).to_vec()
    }
}

/// An entry of the window list.
#[derive(Clone, Default)]
pub struct Task {
    pub handle: u32,
    pub hwnd: u32,
    pub pid: u32,
    pub title: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct System {
    /// Microseconds since boot, and each processor's busy time.
    pub now: u64,
    pub busy: Vec<u64>,
    /// KB.
    pub total: u32,
    pub free: u32,
    pub heap: u32,
    pub swap: u32,
    pub swap_used: u32,
    pub threads: u32,
}

impl System {
    pub fn used(&self) -> u32 {
        self.total.saturating_sub(self.free)
    }
    pub fn memory_load(&self) -> u32 {
        share(self.used() as u64, self.total as u64)
    }
}

#[derive(Clone, Default)]
pub struct Sample {
    pub sys: System,
    pub procs: Vec<Process>,
    pub tasks: Vec<Task>,
}

fn rd64(b: &[u8], o: usize) -> u64 {
    rd32(b, o) as u64 | (rd32(b, o + 4) as u64) << 32
}

/// `part` of `whole` in tenths of a percent, at most 100%.
pub fn share(part: u64, whole: u64) -> u32 {
    if whole == 0 { 0 } else { (part.min(whole) as u128 * 1000 / whole as u128) as u32 }
}

/// Take Rs2QueryProcessInfo's answer apart.
pub fn parse(b: &[u8]) -> Option<(System, Vec<Process>)> {
    let (head, size, count, ncpu) = (rd32(b, 0) as usize, rd32(b, 4) as usize, rd32(b, 8) as usize, rd32(b, 12) as usize);
    if head < 64 + 8 * ncpu || size < 328 || b.len() < head + size * count {
        return None;
    }
    let sys = System {
        now: rd64(b, 16),
        total: rd32(b, 24),
        free: rd32(b, 28),
        heap: rd32(b, 32),
        swap: rd32(b, 36),
        swap_used: rd32(b, 40),
        threads: rd32(b, 44),
        busy: (0..ncpu).map(|i| rd64(b, 64 + 8 * i)).collect(),
    };
    let procs = (0..count)
        .map(|i| {
            let r = &b[head + i * size..][..size];
            Process {
                pid: rd32(r, 0),
                ppid: rd32(r, 4),
                session: rd32(r, 8),
                threads: rd32(r, 12),
                handles: rd32(r, 16),
                priority: rd32(r, 20),
                flags: rd32(r, 24),
                cpu: rd64(r, 32),
                started: rd64(r, 40),
                committed: rd32(r, 48),
                memory: rd32(r, 52),
                shared: rd32(r, 56),
                swapped: rd32(r, 60),
                path: until_nul(&r[64..324]).to_vec(),
                cmdline: rd32(r, 324),
                load: 0,
                title: Vec::new(),
            }
        })
        .collect();
    Some((sys, procs))
}

fn query() -> Option<(System, Vec<Process>)> {
    let mut size = 32 * 1024;
    // More processes may start between two calls: try again with room.
    for _ in 0..8 {
        let mut b = alloc::vec![0u8; size];
        let mut need = 0u32;
        match unsafe { Rs2QueryProcessInfo(b.as_mut_ptr(), size as u32, &mut need) } {
            0 => {
                b.truncate(need as usize);
                return parse(&b);
            }
            111 => size = need as usize + 4096,
            _ => return None,
        }
    }
    None
}

fn tasks(hab: u32) -> Vec<Task> {
    let entry = 4 + core::mem::size_of::<SwCntrl>();
    let n = unsafe { WinQuerySwitchList(hab, core::ptr::null_mut(), 0) } as usize + 8;
    let mut b = alloc::vec![0u8; 4 + n * entry];
    let got = unsafe { WinQuerySwitchList(hab, b.as_mut_ptr(), b.len() as u32) } as usize;
    let mut out = Vec::new();
    for i in 0..got.min(n) {
        let r = &b[4 + i * entry..][..entry];
        let c = unsafe { (r.as_ptr().add(4) as *const SwCntrl).read_unaligned() };
        // SWL_VISIBLE entries only: those the window list shows.
        if c.visibility & 4 == 0 {
            continue;
        }
        // Titles of several lines become one.
        let title = until_nul(&c.title).iter().map(|&ch| if ch < b' ' { b' ' } else { ch }).collect();
        out.push(Task { handle: rd32(r, 0), hwnd: c.hwnd, pid: c.pid, title });
    }
    out
}

/// Each process's share of the processors' time between two samples.
pub fn loads(old: &Sample, new: &mut Sample) {
    let span = new.sys.now.saturating_sub(old.sys.now) * new.sys.busy.len().max(1) as u64;
    for p in new.procs.iter_mut() {
        // A new process (process IDs may be used again) had none before.
        let before = old.procs.iter().find(|o| o.pid == p.pid && o.started == p.started).map_or(0, |o| o.cpu);
        p.load = share(p.cpu.saturating_sub(before), span);
    }
}

/// Now; `old` is the sample before it.
pub fn sample(hab: u32, old: &Sample) -> Option<Sample> {
    let (sys, procs) = query()?;
    let mut s = Sample { sys, procs, tasks: tasks(hab) };
    for p in s.procs.iter_mut() {
        if let Some(t) = s.tasks.iter().find(|t| t.pid == p.pid) {
            p.title = t.title.clone();
        }
    }
    if old.sys.now != 0 {
        loads(old, &mut s);
    }
    Some(s)
}

/// The processors' and the memory's load over the last samples, oldest
/// first, in tenths of a percent.
pub struct History {
    pub cpus: Vec<Vec<u32>>,
    pub cpu: Vec<u32>,
    pub memory: Vec<u32>,
}

fn push(v: &mut Vec<u32>, x: u32) {
    if v.len() == HISTORY {
        v.remove(0);
    }
    v.push(x);
}

impl History {
    pub const fn new() -> History {
        History { cpus: Vec::new(), cpu: Vec::new(), memory: Vec::new() }
    }
    pub fn add(&mut self, old: &System, new: &System) {
        push(&mut self.memory, new.memory_load());
        if old.now == 0 {
            return;
        }
        let span = new.now.saturating_sub(old.now);
        self.cpus.resize(new.busy.len(), Vec::new());
        let mut sum = 0;
        for (i, h) in self.cpus.iter_mut().enumerate() {
            let l = share(new.busy[i].saturating_sub(old.busy.get(i).copied().unwrap_or(0)), span);
            sum += l;
            push(h, l);
        }
        push(&mut self.cpu, sum / new.busy.len().max(1) as u32);
    }
    pub fn now(&self) -> u32 {
        self.cpu.last().copied().unwrap_or(0)
    }
}

// ---- Text ----

/// Tenths of a percent as `12.3`.
pub fn tenths(v: u32) -> Vec<u8> {
    alloc::format!("{}.{}", v / 10, v % 10).into_bytes()
}

/// Microseconds as `h:mm:ss`.
pub fn time(us: u64) -> Vec<u8> {
    let s = us / 1_000_000;
    alloc::format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60).into_bytes()
}

pub fn kb(v: u32) -> Vec<u8> {
    let mut t = num_sep(v as u64, b',');
    t.extend_from_slice(b" K");
    t
}

/// KB as MB.
pub fn mb(v: u32) -> Vec<u8> {
    let mut t = num_sep((v as u64 + 512) / 1024, b',');
    t.extend_from_slice(b" MB");
    t
}

/// The class of a priority (class << 8 | level).
pub fn class_name(priority: u32) -> &'static [u8] {
    match priority >> 8 {
        1 => b"Idle",
        2 => b"Regular",
        3 => b"Critical",
        4 => b"Server",
        _ => b"-",
    }
}

pub fn type_name(p: &Process) -> &'static [u8] {
    if p.pid == 0 {
        b"Kernel"
    } else if file_name(&p.path).eq_ignore_ascii_case(b"VDM.EXE") {
        b"DOS"
    } else if p.flags & F_WIN32 != 0 {
        b"Win32"
    } else if p.flags & F_PM != 0 {
        if p.flags & F_64BIT != 0 { b"PM 64-bit" } else if p.flags & F_16BIT != 0 { b"PM 16-bit" } else { b"PM" }
    } else if p.flags & F_64BIT != 0 {
        b"Text 64-bit"
    } else if p.flags & F_16BIT != 0 {
        b"Text 16-bit"
    } else if p.flags & F_BACKGROUND != 0 {
        b"Detached"
    } else {
        b"Text"
    }
}

/// Processes the system or the desktop does not go on without.
pub fn vital(p: &Process) -> bool {
    let n = p.name().to_ascii_uppercase();
    p.pid == 0 || [&b"PMSHELL.EXE"[..], b"PMSRV.EXE", b"WPSHELL.EXE", b"RS2SHELL.EXE"].contains(&&n[..])
}

/// This process's ID.
pub fn own_pid() -> u32 {
    let mut pib = core::ptr::null_mut();
    unsafe {
        os2::DosGetInfoBlocks(core::ptr::null_mut(), &mut pib);
        // pib_ulpid is the PIB's first field.
        if pib.is_null() { 0 } else { *(pib as *const u32) }
    }
}
