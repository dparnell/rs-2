//! The Details dialog: one process with its command line, memory, threads
//! (Rs2QueryThreadInfo), open files and libraries (DosQuerySysState), as
//! lines of text in a list.

use alloc::vec::Vec;

use pmkit::*;

use crate::data::{self, Process};
use crate::{app, DLG_DETAILS};

unsafe extern "C" {
    #[link_name = "RS2API.31"]
    fn Rs2QueryThreadInfo(pid: u32, buf: *mut u8, cb: u32, needed: *mut u32) -> u32;
    #[link_name = "RS2API.436"]
    fn Rs2W32ProcessMemory(pid: u32, addr: u32, buf: *mut u8, cb: u32, write: u32, done: *mut u32) -> u32;
    #[link_name = "DOSCALLS.368"]
    fn DosQuerySysState(list: u32, level: u32, pid: u32, tid: u32, buf: *mut u8, cb: u32) -> u32;
}

const ID_LIST: u32 = 520;
const ID_REFRESH: u32 = 521;

const QS_PROCESS: u32 = 1;
const QS_MTE: u32 = 4;
const QS_FILESYS: u32 = 8;

pub struct Thread {
    pub tid: u32,
    pub priority: u32,
    pub state: u32,
    pub cpu: u64,
    pub name: Vec<u8>,
}

pub fn threads(pid: u32) -> Vec<Thread> {
    let mut b = alloc::vec![0u8; 64 * 256];
    for _ in 0..4 {
        let mut n = 0;
        match unsafe { Rs2QueryThreadInfo(pid, b.as_mut_ptr(), b.len() as u32, &mut n) } {
            0 => {
                b.truncate(n as usize);
                let one = |r: &[u8]| Thread { tid: rd32(r, 0), priority: rd32(r, 8), state: rd32(r, 12), cpu: rd32(r, 16) as u64 | (rd32(r, 20) as u64) << 32, name: until_nul(&r[32..64]).to_vec() };
                return b.chunks_exact(64).map(one).collect();
            }
            111 => b.resize(n as usize + 1024, 0),
            _ => break,
        }
    }
    Vec::new()
}

/// The parameters it was started with: after its name's NUL.
pub fn parameters(p: &Process) -> Vec<u8> {
    let mut b = [0u8; 1024];
    let mut n = 0;
    if p.cmdline == 0 {
        return Vec::new();
    }
    // As much as there is up to the end of the readable memory.
    unsafe { Rs2W32ProcessMemory(p.pid, p.cmdline, b.as_mut_ptr(), b.len() as u32, 0, &mut n) };
    let b = &b[..n as usize];
    let name = until_nul(b).len();
    let t = until_nul(b.get(name + 1..).unwrap_or(&[]));
    t.iter().copied().skip_while(|&c| c == b' ').collect()
}

struct State {
    b: Vec<u8>,
    base: usize,
}

impl State {
    fn at(&self, a: u32) -> usize {
        (a as usize).wrapping_sub(self.base)
    }
    fn u16(&self, a: u32) -> u16 {
        rd16(&self.b, self.at(a).min(self.b.len()))
    }
    fn u32(&self, a: u32) -> u32 {
        rd32(&self.b, self.at(a).min(self.b.len()))
    }
    fn str(&self, a: u32) -> Vec<u8> {
        self.b.get(self.at(a)..).map_or(Vec::new(), |t| until_nul(t).to_vec())
    }
}

/// The paths of its open files and of the modules it uses.
pub fn files_and_modules(pid: u32) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut size = 128 * 1024;
    let s = loop {
        let mut b = alloc::vec![0u8; size];
        match unsafe { DosQuerySysState(QS_PROCESS | QS_MTE | QS_FILESYS, 0, pid, 0, b.as_mut_ptr(), size as u32) } {
            0 => {
                let base = b.as_ptr() as usize;
                break State { b, base };
            }
            111 if size < 4 << 20 => size *= 2,
            _ => return (Vec::new(), Vec::new()),
        }
    };
    let head = s.base as u32;
    // Files: QSFREC records linked at +4, the name at +16.
    let mut files = Vec::new();
    let mut f = s.u32(head + 28);
    while f != 0 && s.u32(f) == QS_FILESYS && files.len() < 4096 {
        files.push(s.str(f + 16));
        f = s.u32(f + 4);
    }
    // Modules: handle, then imports; the program's and those it loaded,
    // with all they import.
    let mut mods: Vec<(u16, Vec<u8>, Vec<u16>)> = Vec::new();
    let mut m = s.u32(head + 20);
    while m != 0 && mods.len() < 4096 {
        let n = s.u32(m + 8).min(1024);
        mods.push((s.u16(m + 4), s.str(s.u32(m + 20)), (0..n).map(|i| s.u16(m + 24 + 2 * i)).collect()));
        m = s.u32(m);
    }
    let p = s.u32(head + 4);
    let mut todo = Vec::new();
    if p != 0 && s.u32(p) == QS_PROCESS {
        todo.push(s.u16(p + 24));
        let (n, at) = (s.u16(p + 38) as u32, s.u32(p + 48));
        todo.extend((0..n).map(|i| s.u16(at + 2 * i)));
    }
    let mut seen: Vec<u16> = Vec::new();
    let mut names = Vec::new();
    while let Some(h) = todo.pop() {
        if seen.contains(&h) {
            continue;
        }
        seen.push(h);
        if let Some(m) = mods.iter().find(|m| m.0 == h) {
            names.push(m.1.clone());
            todo.extend_from_slice(&m.2);
        }
    }
    // The kernel's own have no path.
    names.retain(|n| n.contains(&b'\\'));
    names.sort();
    names.dedup();
    (files, names)
}

fn state_name(s: u32) -> &'static str {
    match s {
        0 => "ready",
        1 => "running",
        2 => "waiting",
        3 => "suspended",
        5 => "not started",
        _ => "ending",
    }
}

fn lines(p: &Process) -> Vec<Vec<u8>> {
    let a = app();
    let mut v: Vec<Vec<u8>> = Vec::new();
    let mut add = |name: &str, t: &[u8]| v.push([alloc::format!("{name:<16}").as_bytes(), t].concat());
    if p.pid == 0 {
        add("Program", b"the kernel's own threads");
    } else {
        add("Program", &p.path);
        let t = parameters(p);
        if !t.is_empty() {
            add("Parameters", &t);
        }
        if !p.title.is_empty() {
            add("Window", &p.title);
        }
        add("Process", alloc::format!("{} (hexadecimal {:04X}), session {}", p.pid, p.pid, p.session).as_bytes());
        let parent = a.now.procs.iter().find(|q| q.pid == p.ppid && p.ppid != 0).map_or(b"ended".to_vec(), |q| q.name());
        add("Started by", &[alloc::format!("{} (", p.ppid).as_bytes(), &parent, b")"].concat());
        add("Running for", &data::time(a.now.sys.now.saturating_sub(p.started)));
        add("Type", data::type_name(p));
    }
    add("Priority", &[data::class_name(p.priority), alloc::format!(", level {}", p.priority & 0xff).as_bytes()].concat());
    add("CPU time", &[&data::time(p.cpu)[..], b", now ", &data::tenths(p.load), b"%"].concat());
    add("Memory", &data::kb(p.memory));
    if p.pid != 0 {
        add("Committed", &data::kb(p.committed));
        add("Swapped out", &data::kb(p.swapped));
        add("Shared memory", &data::kb(p.shared));
    }
    let ts = threads(p.pid);
    v.push(Vec::new());
    v.push(alloc::format!("Threads ({})", ts.len()).into_bytes());
    v.push(b"    ID  CPU time    Priority       State".to_vec());
    for t in ts {
        let time = data::time(t.cpu);
        let prio = [data::class_name(t.priority), alloc::format!(" {}", t.priority & 0xff).as_bytes()].concat();
        let s = |b: &[u8]| b.iter().map(|&c| c as char).collect::<alloc::string::String>();
        let mut l = alloc::format!("  {:>4}  {:>8}    {:<13}  {}", t.tid, s(&time), s(&prio), state_name(t.state));
        if !t.name.is_empty() {
            l = alloc::format!("{l:<48}{}", s(&t.name));
        }
        v.push(l.into_bytes());
    }
    if p.pid != 0 {
        let (files, mut mods) = files_and_modules(p.pid);
        mods.retain(|m| !m.eq_ignore_ascii_case(&p.path));
        for (title, list) in [("Open files and devices", files), ("Libraries", mods)] {
            v.push(Vec::new());
            v.push(alloc::format!("{title} ({})", list.len()).into_bytes());
            v.extend(list.into_iter().map(|f| [b"  ", &f[..]].concat()));
        }
    }
    v
}

fn fill(h: u32) {
    let a = app();
    let (pid, started) = unsafe { (*core::ptr::addr_of!(SHOWN)).clone() };
    let top = dlg_msg(h, ID_LIST, LM_QUERYTOPINDEX, 0, 0);
    let list = item(h, ID_LIST);
    unsafe { WinEnableWindowUpdate(list, 0) };
    dlg_msg(h, ID_LIST, LM_DELETEALL, 0, 0);
    match a.now.procs.iter().find(|p| p.pid == pid && p.started == started) {
        Some(p) => {
            for l in lines(p) {
                lb_add(h, ID_LIST, &l);
            }
            // (LIT_NONE from the empty list at first.)
            dlg_msg(h, ID_LIST, LM_SETTOPINDEX, if top == LIT_NONE { 0 } else { top }, 0);
        }
        None => {
            lb_add(h, ID_LIST, b"The process has ended.");
        }
    }
    unsafe { WinEnableWindowUpdate(list, 1) };
}

/// The process shown: its ID and when it started.
static mut SHOWN: (u32, u64) = (0, 0);

extern "C" fn proc_(h: u32, m: u32, mp1: u32, mp2: u32) -> u32 {
    match m {
        WM_INITDLG => {
            fill(h);
            unsafe { WinSetFocus(HWND_DESKTOP, item(h, ID_LIST)) };
            1
        }
        WM_COMMAND => {
            match lo(mp1) {
                ID_REFRESH => {
                    crate::refresh();
                    fill(h);
                }
                id if id == DID_OK || id == DID_CANCEL => {
                    unsafe { WinDismissDlg(h, id) };
                }
                _ => {}
            }
            0
        }
        _ => unsafe { WinDefDlgProc(h, m, mp1, mp2) },
    }
}

pub fn show(p: &Process) {
    unsafe { SHOWN = (p.pid, p.started) };
    let title = [&p.name()[..], b" - Details"].concat();
    let tpl = template(
        dialog_frame(&title, DLG_DETAILS, 330, 200),
        alloc::vec![
            list_box((8, 28, 314, 164), ID_LIST, LS_HORZSCROLL).font(b"10.System Monospaced"),
            button(b"Close", (8, 7, 46), DID_OK, BS_DEFAULT),
            button(b"Refresh", (60, 7, 46), ID_REFRESH, 0),
            help_button((112, 7, 46), 0x3f5),
        ],
    );
    run_dialog(app().frame, proc_, &tpl, 0);
}
